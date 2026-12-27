//! Replaces account ids inside encoded protobuf messages.
//!
//! The raw endpoints pass on Valve's messages as they are. Decoding and encoding them again would
//! drop every field our definitions lack, so this edits the encoded bytes in place.

use std::collections::HashSet;

const WIRE_VARINT: u64 = 0;
const WIRE_FIXED64: u64 = 1;
const WIRE_LENGTH_DELIMITED: u64 = 2;
const WIRE_FIXED32: u64 = 5;

/// Sets the varint field at `path` (field numbers from the outermost message inwards) to 0 wherever
/// it holds one of `ids`, and returns how many it changed.
///
/// The 0 is padded to the length of the id it replaces, which decoders accept, so no length prefix
/// changes. `None` if `message` is not well formed: some of it may be left unmasked then.
pub(crate) fn zero_ids(message: &mut [u8], path: &[u64], ids: &HashSet<u32>) -> Option<usize> {
    let (field, nested) = path.split_first()?;
    let mut masked = 0_usize;
    let mut rest = message;
    while !rest.is_empty() {
        let (tag, tag_len) = read_varint(rest)?;
        rest = rest.get_mut(tag_len..)?;
        let is_target = tag >> 3 == *field;
        let len = match tag & 7 {
            WIRE_VARINT => {
                let (value, len) = read_varint(rest)?;
                if is_target
                    && nested.is_empty()
                    && u32::try_from(value).is_ok_and(|id| ids.contains(&id))
                {
                    write_padded_varint(rest.get_mut(..len)?, 0);
                    masked = masked.saturating_add(1);
                }
                len
            }
            WIRE_FIXED64 => 8,
            WIRE_FIXED32 => 4,
            WIRE_LENGTH_DELIMITED => {
                let (len, prefix_len) = read_varint(rest)?;
                rest = rest.get_mut(prefix_len..)?;
                let len = usize::try_from(len).ok()?;
                if is_target && !nested.is_empty() {
                    masked = masked.saturating_add(zero_ids(rest.get_mut(..len)?, nested, ids)?);
                }
                len
            }
            _ => return None,
        };
        rest = rest.get_mut(len..)?;
    }
    Some(masked)
}

/// Writes `value` as a varint that fills `out`. `false` if it does not fit.
pub(crate) fn write_padded_varint(out: &mut [u8], mut value: u64) -> bool {
    let Some((last, head)) = out.split_last_mut() else {
        return false;
    };
    for byte in head {
        *byte = (value & 0x7f) as u8 | 0x80;
        value >>= 7;
    }
    *last = (value & 0x7f) as u8;
    value < 0x80
}

/// The varint at the start of `buf` and its length.
fn read_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0_u64;
    for (index, byte) in buf.iter().take(10).enumerate() {
        let shift = u32::try_from(index).ok()?.checked_mul(7)?;
        value |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some((value, index.checked_add(1)?));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use prost::Message as _;
    use valveprotos::deadlock::c_msg_match_meta_data_contents::{MatchInfo, Players};
    use valveprotos::deadlock::{CMsgMatchMetaData, CMsgMatchMetaDataContents};

    use super::*;

    fn file(account_ids: &[u32]) -> CMsgMatchMetaData {
        let contents = CMsgMatchMetaDataContents {
            match_info: Some(MatchInfo {
                duration_s: Some(7),
                match_id: Some(7),
                players: account_ids
                    .iter()
                    .map(|id| Players {
                        account_id: Some(*id),
                        kills: Some(7),
                        ..Players::default()
                    })
                    .collect(),
                ..MatchInfo::default()
            }),
        };
        CMsgMatchMetaData {
            version: Some(7),
            match_details: Some(contents.encode_to_vec()),
            match_id: Some(7),
        }
    }

    #[test]
    fn only_the_listed_ids_at_the_path_become_zero() {
        let ids = HashSet::from([7, 415_263_606, u32::MAX]);
        let mut bytes = file(&[7, 8, 415_263_606, u32::MAX]).encode_to_vec();
        let len = bytes.len();
        assert_eq!(zero_ids(&mut bytes, &[2, 2, 4, 1], &ids), Some(3));
        assert_eq!(bytes.len(), len);
        let details = CMsgMatchMetaData::decode(bytes.as_slice()).unwrap();
        let contents =
            CMsgMatchMetaDataContents::decode(details.match_details.as_deref().unwrap()).unwrap();
        let expected = file(&[0, 8, 0, 0]);
        assert_eq!(
            contents,
            CMsgMatchMetaDataContents::decode(expected.match_details.as_deref().unwrap()).unwrap()
        );
        assert_eq!((details.version, details.match_id), (Some(7), Some(7)));
    }

    #[test]
    fn a_message_without_listed_ids_is_unchanged() {
        let original = file(&[8, 9]).encode_to_vec();
        let mut bytes = original.clone();
        assert_eq!(
            zero_ids(&mut bytes, &[2, 2, 4, 1], &HashSet::from([7])),
            Some(0)
        );
        assert_eq!(bytes, original);
    }

    #[test]
    fn a_cut_off_message_is_an_error() {
        let mut bytes = file(&[7]).encode_to_vec();
        bytes.truncate(bytes.len() - 5);
        assert_eq!(
            zero_ids(&mut bytes, &[2, 2, 4, 1], &HashSet::from([7])),
            None
        );
    }

    #[test]
    fn padded_varints_fill_the_buffer() {
        let mut out = [0xff; 3];
        assert!(write_padded_varint(&mut out, 22_610));
        assert_eq!(read_varint(&out), Some((22_610, 3)));
        assert!(write_padded_varint(&mut out, 1));
        assert_eq!(read_varint(&out), Some((1, 3)));
        assert!(!write_padded_varint(&mut out, 1 << 21));
    }
}
