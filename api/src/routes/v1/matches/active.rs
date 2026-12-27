use core::time::Duration;
use std::collections::HashSet;
use std::sync::LazyLock;
use std::time::Instant;

use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use bytes::Bytes;
use itertools::Itertools as _;
use moka::Expiry;
use moka::future::Cache;
use prost::Message as _;
use serde::Deserialize;
use steam_proxy::SteamProxyOptions;
use utoipa::IntoParams;
use valveprotos::deadlock::{
    CMsgClientToGcGetActiveMatches, CMsgClientToGcGetActiveMatchesResponse,
    EgcCitadelClientMessages,
};

use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::routes::v1::matches::types::ActiveMatch;
use crate::services::protected_accounts::protected_accounts;
use crate::services::rate_limiter::{DOCUMENTED_DEFAULT, describe};
use crate::services::steam::types::{SteamProxyErrorResponse as _, SteamProxyResult};
use crate::utils::protobuf_mask::{write_padded_varint, zero_ids};

#[derive(Deserialize, IntoParams)]
pub(super) struct ActiveMatchesQuery {
    /// The account ID to filter active matches by (`SteamID3`)
    #[serde(default, deserialize_with = "steam_id::de::account_id_option")]
    #[deprecated(since = "0.1.0")]
    account_id: Option<u32>,
    /// Comma separated list of account ids to include
    #[param(inline, min_items = 1, max_items = 1_000)]
    #[serde(default, deserialize_with = "steam_id::de::account_ids_option")]
    account_ids: Option<Vec<u32>>,
}

/// How long a fetched list is served.
const ACTIVE_MATCHES_TTL: Duration = Duration::from_mins(1);

/// Serves a fetched list for [`ACTIVE_MATCHES_TTL`] and a failure for 5–10 s (longer when Steam
/// asks for a longer wait), so requests during an outage fail fast instead of each retrying Steam.
struct ActiveMatchesExpiry;

impl Expiry<(), SteamProxyResult<Bytes>> for ActiveMatchesExpiry {
    fn expire_after_create(
        &self,
        (): &(),
        value: &SteamProxyResult<Bytes>,
        _: Instant,
    ) -> Option<Duration> {
        Some(match value {
            Ok(_) => ACTIVE_MATCHES_TTL,
            Err(e) => Duration::from_secs(e.retry_after_secs().unwrap_or(0).clamp(5, 10)),
        })
    }
}

static ACTIVE_MATCHES: LazyLock<Cache<(), SteamProxyResult<Bytes>>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(1)
        .expire_after(ActiveMatchesExpiry)
        .build()
});

/// The cached active matches. Concurrent misses share a single Steam call and its outcome.
async fn fetch_cached_active_matches(state: &AppState) -> SteamProxyResult<Bytes> {
    ACTIVE_MATCHES
        .get_with((), async {
            let steam_response = state
                .steam_client
                .call_steam_proxy_raw(
                    EgcCitadelClientMessages::KEMsgClientToGcGetActiveMatches,
                    &CMsgClientToGcGetActiveMatches::default(),
                    SteamProxyOptions {
                        in_all_groups: Some(&["LowRateLimitApis"]),
                        in_any_groups: None,
                        cooldown: Duration::from_mins(10),
                        soft_cooldown: None,
                        request_timeout: Duration::from_secs(2),
                        username: None,
                    },
                )
                .await?;
            Ok(BASE64_STANDARD.decode(&steam_response.data)?.into())
        })
        .await
}

/// Bytes before the snappy-compressed `CMsgClientToGCGetActiveMatchesResponse`: a message number
/// (3 bytes with its tag) and the length of the compressed message (4 bytes with its tag).
const HEADER_LEN: usize = 7;
/// The part of the header that holds the length.
const LENGTH_BYTES: core::ops::Range<usize> = 4..HEADER_LEN;

/// Where the response holds the players' account ids: `active_matches`, `players`, `account_id`.
const ACCOUNT_ID_PATH: &[u64] = &[1, 4, 1];

/// The active matches with 0 in place of the protected players' account ids.
async fn fetch_active_matches_raw(state: &AppState) -> APIResult<Bytes> {
    let raw_data = fetch_cached_active_matches(state).await?;
    let protected = protected_accounts(&state.pg_client).await?;
    anonymize_active_matches(raw_data, &protected)
}

fn decompress_active_matches(raw_data: &[u8]) -> APIResult<Vec<u8>> {
    let compressed = raw_data
        .get(HEADER_LEN..)
        .ok_or_else(|| APIError::internal("Invalid active matches data"))?;
    Ok(snap::raw::Decoder::new().decompress_vec(compressed)?)
}

fn anonymize_active_matches(raw_data: Bytes, protected: &HashSet<u32>) -> APIResult<Bytes> {
    let invalid = || APIError::internal("Invalid active matches data");
    let mut message = decompress_active_matches(&raw_data)?;
    if zero_ids(&mut message, ACCOUNT_ID_PATH, protected).ok_or_else(invalid)? == 0 {
        return Ok(raw_data);
    }
    let compressed = snap::raw::Encoder::new().compress_vec(&message)?;
    let mut out = raw_data.get(..HEADER_LEN).ok_or_else(invalid)?.to_vec();
    // Always 3 bytes long, so the message stays where readers expect it.
    let length = out.get_mut(LENGTH_BYTES).ok_or_else(invalid)?;
    if !write_padded_varint(length, compressed.len() as u64) {
        return Err(invalid());
    }
    out.extend_from_slice(&compressed);
    Ok(out.into())
}

fn parse_active_matches_raw(raw_data: &[u8]) -> APIResult<Vec<ActiveMatch>> {
    let decompressed_data = decompress_active_matches(raw_data)?;
    let decoded_message =
        CMsgClientToGcGetActiveMatchesResponse::decode(decompressed_data.as_ref())?;
    Ok(decoded_message
        .active_matches
        .into_iter()
        .map_into()
        .collect())
}

#[utoipa::path(
    get,
    path = "/active/raw",
    responses(
        (status = OK, body = [u8]),
        (status = INTERNAL_SERVER_ERROR, description = "Fetching active matches failed")
    ),
    tags = ["Matches"],
    summary = "Active as Protobuf",
    description = describe(
        "
Returns active matches that are currently being played, serialized as protobuf message.

Fetched from the watch tab in game, which is limited to the **top 200 matches**.

Players who opted out of tracking have an `account_id` of 0.

You have to decode the protobuf message.

Protobuf definitions can be found here: [https://github.com/SteamDatabase/Protobufs](https://github.com/SteamDatabase/Protobufs)

Relevant Protobuf Message:
- CMsgClientToGcGetActiveMatchesResponse

    ",
        DOCUMENTED_DEFAULT,
    )
)]
pub(super) async fn active_matches_raw(
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    fetch_active_matches_raw(&state).await
}

#[utoipa::path(
    get,
    path = "/active",
    params(ActiveMatchesQuery),
    responses(
        (status = OK, body = [ActiveMatch]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Fetching or parsing active matches failed")
    ),
    tags = ["Matches"],
    summary = "Active",
    description = describe(
        "
Returns active matches that are currently being played.

Fetched from the watch tab in game, which is limited to the **top 200 matches**.

Players who opted out of tracking have an `account_id` of 0.

    ",
        DOCUMENTED_DEFAULT,
    )
)]
pub(super) async fn active_matches(
    Query(query): Query<ActiveMatchesQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    let raw_data = fetch_active_matches_raw(&state).await?;
    let mut active_matches = parse_active_matches_raw(&raw_data)?;

    // Filter by account id if provided
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    if let Some(account_id) = query.account_id {
        active_matches.retain(|m| {
            m.players
                .iter()
                .any(|p| account_id != 0 && p.account_id == Some(account_id))
        });
    }
    if let Some(account_ids) = query.account_ids {
        // 0 stands for every protected player, so it is no one to filter by.
        let account_ids: HashSet<u32> = account_ids.into_iter().filter(|id| *id != 0).collect();
        active_matches.retain(|m| {
            m.players
                .iter()
                .any(|p| p.account_id.is_some_and(|a| account_ids.contains(&a)))
        });
    }

    Ok(Json(active_matches))
}

#[cfg(test)]
mod tests {
    use valveprotos::deadlock::CMsgDevMatchInfo;
    use valveprotos::deadlock::c_msg_dev_match_info::MatchPlayer;

    use super::*;

    #[test]
    fn protected_players_are_zero_and_the_header_fits_the_new_length() {
        let message = CMsgClientToGcGetActiveMatchesResponse {
            active_matches: vec![CMsgDevMatchInfo {
                players: [415_263_606, 8]
                    .map(|id| MatchPlayer {
                        account_id: Some(id),
                        ..MatchPlayer::default()
                    })
                    .to_vec(),
                ..CMsgDevMatchInfo::default()
            }],
        }
        .encode_to_vec();
        let compressed = snap::raw::Encoder::new().compress_vec(&message).unwrap();
        let mut raw = vec![0x08, 0xf4, 0x47, 0x12, 0, 0, 0];
        assert!(write_padded_varint(
            &mut raw[LENGTH_BYTES],
            compressed.len() as u64
        ));
        raw.extend_from_slice(&compressed);
        let raw = Bytes::from(raw);

        let untouched = anonymize_active_matches(raw.clone(), &HashSet::from([9])).unwrap();
        assert_eq!(untouched, raw);

        let masked = anonymize_active_matches(raw, &HashSet::from([415_263_606])).unwrap();
        let mut length = [0; 3];
        assert!(write_padded_varint(
            &mut length,
            (masked.len() - HEADER_LEN) as u64
        ));
        assert_eq!(masked[..4], [0x08, 0xf4, 0x47, 0x12]);
        assert_eq!(masked[LENGTH_BYTES], length);
        let matches = parse_active_matches_raw(&masked).unwrap();
        let ids: Vec<_> = matches[0].players.iter().map(|p| p.account_id).collect();
        assert_eq!(ids, [Some(0), Some(8)]);
    }
}
