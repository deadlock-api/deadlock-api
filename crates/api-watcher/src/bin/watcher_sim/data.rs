//! Exported request logs: parsed once from the TSV export into a compact binary file of
//! interned tables and fixed-size records, which every run loads in seconds.

use core::net::IpAddr;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead as _, BufReader, BufWriter, Read as _, Write};
use std::path::Path;
use std::sync::Arc;

use api_watcher::fnv1a;

pub(crate) type BoxError = Box<dyn core::error::Error + Send + Sync>;

const MAGIC: &[u8; 8] = b"AWSIM001";
const RECORD_BYTES: usize = 40;

/// One logged request without an API key.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Record {
    pub(crate) ts_ms: u64,
    /// `fnv1a(Accept, Accept-Encoding)`: all the export has of the header fingerprint.
    pub(crate) headers: u64,
    pub(crate) ip: u32,
    /// Index into [`Tables::sites`]; 0 is no site.
    pub(crate) site: u32,
    pub(crate) ua: u32,
    pub(crate) params: u32,
    /// Compressed kilobytes `ClickHouse` read for it, rounded up.
    pub(crate) ch_kb: u32,
    pub(crate) route: u16,
    pub(crate) status: u16,
}

#[derive(Debug, Default)]
pub(crate) struct Tables {
    pub(crate) ips: Vec<IpAddr>,
    pub(crate) sites: Vec<Option<Arc<str>>>,
    pub(crate) uas: Vec<Arc<str>>,
    /// `METHOD /route/{template}`.
    pub(crate) routes: Vec<Arc<str>>,
    /// Sorted query parameter names, comma-separated.
    pub(crate) params: Vec<Arc<str>>,
}

pub(crate) struct Data {
    pub(crate) tables: Tables,
    pub(crate) records: Vec<Record>,
}

#[derive(Default)]
struct Interner {
    ids: HashMap<String, u32>,
    list: Vec<String>,
}

impl Interner {
    fn id(&mut self, value: &str) -> u32 {
        if let Some(&id) = self.ids.get(value) {
            return id;
        }
        let id = u32::try_from(self.list.len()).unwrap_or(u32::MAX);
        self.list.push(value.to_owned());
        self.ids.insert(value.to_owned(), id);
        id
    }
}

/// Parses the TSV export (`export.sql`: `ts`, `ip`, `ua`, `ref_host`, `accept`, `enc`, `method`,
/// `path`, `params`, `uri_hash`, `status`, `ch_bytes`, `retry_after`) into `output`. Returns (records, skipped lines).
pub(crate) fn prepare(input: &Path, output: &Path) -> Result<(u64, u64), BoxError> {
    let reader = BufReader::with_capacity(1 << 20, zstd::Decoder::new(File::open(input)?)?);
    let (mut ips, mut sites, mut uas, mut routes, mut params) = (
        Interner::default(),
        Interner::default(),
        Interner::default(),
        Interner::default(),
        Interner::default(),
    );
    // Site 0 is "no site".
    sites.id("");
    let mut records = Vec::new();
    let mut skipped = 0_u64;
    for line in reader.split(b'\n') {
        let line = line?;
        let line = String::from_utf8_lossy(&line);
        let fields: Vec<&str> = line.split('\t').collect();
        let [
            ts,
            ip,
            ua,
            ref_host,
            accept,
            enc,
            method,
            path,
            names,
            _uri,
            status,
            ch,
            _retry,
        ] = fields.as_slice()
        else {
            skipped = skipped.saturating_add(1);
            continue;
        };
        let (Ok(ts_ms), Ok(addr), Ok(status), Ok(ch_bytes)) = (
            ts.parse::<u64>(),
            ip.parse::<IpAddr>(),
            status.parse::<u16>(),
            ch.parse::<u64>(),
        ) else {
            skipped = skipped.saturating_add(1);
            continue;
        };
        let site = ref_host.strip_prefix("www.").unwrap_or(ref_host);
        let route = routes.id(&format!("{method} {path}"));
        records.push(Record {
            ts_ms,
            headers: fnv1a(&[accept.as_bytes(), enc.as_bytes()]),
            ip: ips.id(&addr.to_string()),
            site: sites.id(site),
            ua: uas.id(ua),
            params: params.id(names),
            ch_kb: u32::try_from(ch_bytes.div_ceil(1000)).unwrap_or(u32::MAX),
            route: u16::try_from(route).unwrap_or(u16::MAX),
            status,
        });
    }
    records.sort_by_key(|r| r.ts_ms);

    let mut out = BufWriter::with_capacity(1 << 20, File::create(output)?);
    out.write_all(MAGIC)?;
    for table in [
        &ips.list,
        &sites.list,
        &uas.list,
        &routes.list,
        &params.list,
    ] {
        write_u64(&mut out, u64::try_from(table.len())?)?;
        for value in table {
            write_u64(&mut out, u64::try_from(value.len())?)?;
            out.write_all(value.as_bytes())?;
        }
    }
    write_u64(&mut out, u64::try_from(records.len())?)?;
    for r in &records {
        out.write_all(&r.ts_ms.to_le_bytes())?;
        out.write_all(&r.headers.to_le_bytes())?;
        for value in [r.ip, r.site, r.ua, r.params, r.ch_kb] {
            out.write_all(&value.to_le_bytes())?;
        }
        out.write_all(&r.route.to_le_bytes())?;
        out.write_all(&r.status.to_le_bytes())?;
    }
    out.flush()?;
    Ok((u64::try_from(records.len())?, skipped))
}

fn write_u64(out: &mut impl Write, value: u64) -> std::io::Result<()> {
    out.write_all(&value.to_le_bytes())
}

/// Reads fixed-width little-endian values from a byte buffer.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BoxError> {
        let end = self.pos.checked_add(n).ok_or("overflow")?;
        let bytes = self.buf.get(self.pos..end).ok_or("truncated file")?;
        self.pos = end;
        Ok(bytes)
    }

    fn u64(&mut self) -> Result<u64, BoxError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }

    fn usize(&mut self) -> Result<usize, BoxError> {
        Ok(usize::try_from(self.u64()?)?)
    }

    fn strings(&mut self) -> Result<Vec<String>, BoxError> {
        let count = self.usize()?;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let len = self.usize()?;
            out.push(String::from_utf8(self.take(len)?.to_vec())?);
        }
        Ok(out)
    }
}

fn le_u32(bytes: &[u8], at: usize) -> Result<u32, BoxError> {
    let end = at.checked_add(4).ok_or("overflow")?;
    Ok(u32::from_le_bytes(
        bytes.get(at..end).ok_or("short record")?.try_into()?,
    ))
}

fn le_u16(bytes: &[u8], at: usize) -> Result<u16, BoxError> {
    let end = at.checked_add(2).ok_or("overflow")?;
    Ok(u16::from_le_bytes(
        bytes.get(at..end).ok_or("short record")?.try_into()?,
    ))
}

fn le_u64(bytes: &[u8], at: usize) -> Result<u64, BoxError> {
    let end = at.checked_add(8).ok_or("overflow")?;
    Ok(u64::from_le_bytes(
        bytes.get(at..end).ok_or("short record")?.try_into()?,
    ))
}

pub(crate) fn load(path: &Path) -> Result<Data, BoxError> {
    let mut buf = Vec::new();
    File::open(path)?.read_to_end(&mut buf)?;
    let mut cursor = Cursor { buf: &buf, pos: 0 };
    if cursor.take(MAGIC.len())? != MAGIC {
        return Err("not a watcher-sim data file".into());
    }
    let ips = cursor
        .strings()?
        .iter()
        .map(|s| s.parse::<IpAddr>())
        .collect::<Result<Vec<_>, _>>()?;
    let sites = cursor
        .strings()?
        .into_iter()
        .map(|s| (!s.is_empty()).then(|| Arc::from(s)))
        .collect();
    let to_arcs = |v: Vec<String>| v.into_iter().map(Arc::from).collect::<Vec<Arc<str>>>();
    let uas = to_arcs(cursor.strings()?);
    let routes = to_arcs(cursor.strings()?);
    let params = to_arcs(cursor.strings()?);
    let count = cursor.usize()?;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        let b = cursor.take(RECORD_BYTES)?;
        records.push(Record {
            ts_ms: le_u64(b, 0)?,
            headers: le_u64(b, 8)?,
            ip: le_u32(b, 16)?,
            site: le_u32(b, 20)?,
            ua: le_u32(b, 24)?,
            params: le_u32(b, 28)?,
            ch_kb: le_u32(b, 32)?,
            route: le_u16(b, 36)?,
            status: le_u16(b, 38)?,
        });
    }
    Ok(Data {
        tables: Tables {
            ips,
            sites,
            uas,
            routes,
            params,
        },
        records,
    })
}
