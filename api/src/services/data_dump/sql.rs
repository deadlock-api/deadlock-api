//! `ClickHouse` statements the dump runs. Every export is an `INSERT INTO FUNCTION s3(...)`, so
//! `ClickHouse` encodes the Parquet or Vortex file and uploads it itself; nothing streams
//! through the API.

use std::collections::BTreeMap;

use super::compaction::Chunk;
use super::manifest::{Column, LakeFormat};

pub(crate) const LOG_COMMENT: &str = "data_dump";

/// R2 requires every multipart part except the last to have the same size, so the part size
/// is fixed at 64 MiB and `ClickHouse`'s usual doubling after 500 parts is disabled.
const S3_SETTINGS: &str = "s3_truncate_on_insert = 1, \
    s3_min_upload_part_size = 67108864, \
    s3_upload_part_size_multiply_parts_count_threshold = 100000";

/// Readers fetch every column chunk of every row group with its own ranged GET, each one an R2
/// Class B operation. `match_player` rows are wide, so the default 512 MiB (uncompressed) row
/// group held only ~66k rows; 2 GiB cuts those GETs ~4x. Writer memory grows with the row group
/// (~8 GB per export at 4 threads, ~11 GB at 12), so 4 GiB would not fit `dump_user`'s 16 GiB.
///
/// 8 MiB pages give zstd more context (−1.2%), and 5 bits per bloom filter value (~10% false
/// positives instead of ~1%) still prunes `account_id` lookups (−1.9%); writer memory +2%.
/// zstd 3 instead of 9: files +3.3%, export CPU −32% (370 MB base file, `clickhouse local`
/// 26.11 at 4 threads, 2026-11-25: 14.5 → 9.8 CPU-s; level 5 was 11.4 at +1.6%). Higher
/// levels shrink files only 1–3% more at 4–7x the writer CPU.
const PARQUET_SETTINGS: &str = "output_format_parquet_compression_method = 'zstd', \
    output_format_compression_level = 3, \
    output_format_parquet_data_page_size = 8388608, \
    output_format_parquet_write_page_index = 1, \
    output_format_parquet_write_bloom_filter = 1, \
    output_format_parquet_bloom_filter_bits_per_value = 5, \
    output_format_parquet_string_as_string = 1, \
    output_format_parquet_row_group_size_bytes = 2147483648";

/// The compact preset adds Zstd for strings and Pco for numbers to Vortex's default encodings.
/// On a 262k-row `match_player` base file (2026-12-06, vortex 0.95): 369 MB instead of 779 MB
/// (Parquet: 430 MB), reads still 2–7x faster than Parquet in `DuckDB`. No other writer setting
/// changed the size by more than 1%. The encoding runs on up to `max_threads` threads (4 for
/// `dump_user`) and writes the same bytes as one thread: 4.1 s instead of 11.9 s wall for that
/// file (`ClickHouse` 26.12). Releases before 26.12 reject both settings; see
/// [`supports_vortex_writer`].
const VORTEX_SETTINGS: &str =
    "output_format_vortex_compression = 'compact', output_format_vortex_parallel_encoding = 1";

/// Columns written with the default preset instead of the compact one: on the same file
/// (2026-12-11, `DuckDB` 2.0.1, one thread) these decode ≥1.25x faster with it while their size
/// grows ≤20%. Together +3.1 MB (+0.8%) per 369 MB file; queries filtering on
/// `items.item_id` run 3.2x faster, on `account_id` 1.7x, hero aggregates 1.5x. The columns
/// compact shrinks most (e.g. `stats.*` 1.3–5x, `custom_user_stats_deltas` 2.5x) stay compact
/// although they decode ~2x slower. Names of columns the table no longer has are skipped.
const VORTEX_DEFAULT_PRESET_COLUMNS: &[(&str, &[&str])] = &[(
    "match_player",
    &[
        "items.item_id",
        "account_id",
        "assists",
        "net_worth",
        "last_hits",
        "death_details.time_to_kill_s",
        "accolades.accolade_id",
    ],
)];

/// Where and how a table's files are written.
pub(crate) struct Sink<'a> {
    pub(crate) named_collection: &'a str,
    pub(crate) format: LakeFormat,
    /// The `SELECT` list of the export (see [`projection`]).
    pub(crate) projection: String,
    /// The writer settings of the export (see [`writer_settings`]).
    settings: String,
}

impl<'a> Sink<'a> {
    pub(crate) fn new(
        named_collection: &'a str,
        format: LakeFormat,
        table: &str,
        columns: &[Column],
    ) -> Self {
        Self {
            named_collection,
            format,
            projection: projection(format, columns),
            settings: writer_settings(format, table, columns),
        }
    }

    fn target(&self, key: &str) -> String {
        target(self.named_collection, self.format, key)
    }

    fn settings(&self) -> String {
        format!("{S3_SETTINGS}, {}", self.settings)
    }
}

/// The format settings that export `table` (with `columns`) in `format`.
fn writer_settings(format: LakeFormat, table: &str, columns: &[Column]) -> String {
    if format == LakeFormat::Parquet {
        return PARQUET_SETTINGS.to_owned();
    }
    let overrides: Vec<String> = VORTEX_DEFAULT_PRESET_COLUMNS
        .iter()
        .filter(|(t, _)| *t == table)
        .flat_map(|(_, names)| names.iter())
        .filter(|name| columns.iter().any(|c| c.name == **name))
        .map(|name| format!("{}: 'default'", quote(name)))
        .collect();
    if overrides.is_empty() {
        VORTEX_SETTINGS.to_owned()
    } else {
        format!(
            "{VORTEX_SETTINGS}, output_format_vortex_compression_by_column = {{{}}}",
            overrides.join(", ")
        )
    }
}

/// Whether the server has the Vortex writer settings the Vortex lake is written with
/// (`ClickHouse` 26.12+).
pub(crate) const fn supports_vortex_writer() -> &'static str {
    "SELECT toInt64(count() = 3) FROM system.settings WHERE name IN \
     ('output_format_vortex_compression', 'output_format_vortex_compression_by_column', \
     'output_format_vortex_parallel_encoding')"
}

/// The `SELECT` list that exports a table with `columns`: `*`, and for Vortex every column
/// whose type the Vortex readers cannot take as it is cast to one they can (see
/// [`vortex_type`]).
pub(crate) fn projection(format: LakeFormat, columns: &[Column]) -> String {
    if format == LakeFormat::Parquet {
        return "*".to_owned();
    }
    let casts: Vec<String> = columns
        .iter()
        .filter_map(|c| {
            let to = vortex_type(&c.ch_type);
            (to != c.ch_type.trim()).then(|| {
                let ident = format!("`{}`", c.name.replace('\\', "\\\\").replace('`', "\\`"));
                format!("CAST({ident} AS {to}) AS {ident}")
            })
        })
        .collect();
    if casts.is_empty() {
        "*".to_owned()
    } else {
        format!("* REPLACE ({})", casts.join(", "))
    }
}

/// `ch_type` as the Vortex export writes it:
/// - `Enum` as `String`: the writer maps an enum to its integer and loses the labels.
/// - `DateTime` and `DateTime64` as microseconds in UTC: `DuckDB`'s Vortex extension rejects a
///   whole file with second or millisecond timestamps.
/// - `Map(K, V)` as `Array(Tuple(key K, value V))`: `DuckDB`'s Vortex extension cannot read
///   Vortex maps. A key lookup with `list_filter` is also ~4x faster than `DuckDB` building a
///   `MAP` from it.
///
/// Inside `Nullable`, `Array`, `LowCardinality` and `Tuple` too. Every other type stays.
pub(crate) fn vortex_type(ch_type: &str) -> String {
    let ch_type = ch_type.trim();
    let Some((name, args)) = split_type(ch_type) else {
        return ch_type.to_owned();
    };
    match (name, args.as_deref()) {
        ("Enum8" | "Enum16", Some(_)) => "String".to_owned(),
        ("DateTime" | "DateTime64", _) => "DateTime64(6, 'UTC')".to_owned(),
        ("Map", Some([key, value])) => format!(
            "Array(Tuple(key {}, value {}))",
            vortex_type(key),
            vortex_type(value)
        ),
        ("Nullable" | "Array" | "LowCardinality" | "Tuple", Some(args)) => format!(
            "{name}({})",
            args.iter()
                .map(|a| vortex_element(a))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => ch_type.to_owned(),
    }
}

/// A type argument: a type, or a named tuple element (`name Type`).
fn vortex_element(arg: &str) -> String {
    if split_type(arg).is_some() {
        return vortex_type(arg);
    }
    match arg.split_once(' ') {
        Some((name, ty)) => format!("{name} {}", vortex_type(ty)),
        None => arg.to_owned(),
    }
}

/// `Name` or `Name(arg, ...)` covering all of `ty`, with the arguments split at their
/// top-level commas. `None` for anything else, such as a named tuple element.
fn split_type(ty: &str) -> Option<(&str, Option<Vec<&str>>)> {
    let name_end = ty
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(ty.len());
    let name = ty.get(..name_end).filter(|n| !n.is_empty())?;
    let rest = ty.get(name_end..)?.trim_start();
    if rest.is_empty() {
        return Some((name, None));
    }
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    Some((name, Some(split_args(inner)?)))
}

/// `args` split at the commas outside parentheses and quotes; `None` if they do not balance.
fn split_args(args: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut start = 0usize;
    for (i, c) in args.char_indices() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '\'') => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '\'' => quoted = true,
            '(' => depth = depth.checked_add(1)?,
            ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                parts.push(args.get(start..i)?.trim());
                start = i.checked_add(1)?;
            }
            _ => {}
        }
    }
    if depth != 0 || quoted {
        return None;
    }
    parts.push(args.get(start..)?.trim());
    Some(parts)
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn view(table: &str) -> String {
    format!("dump.`{table}`")
}

fn target(named_collection: &str, format: LakeFormat, key: &str) -> String {
    match format {
        LakeFormat::Parquet => format!("s3({named_collection}, filename = {})", quote(key)),
        LakeFormat::Vortex => format!(
            "s3({named_collection}, filename = {}, format = 'Vortex')",
            quote(key)
        ),
    }
}

/// Columns of the `dump` view with the comment of the same-named base table column (views
/// do not carry column comments).
pub(crate) fn columns(table: &str) -> String {
    format!(
        "SELECT v.name AS name, v.type AS type, b.comment AS comment \
         FROM system.columns AS v \
         LEFT JOIN system.columns AS b ON b.database = 'default' AND b.table = v.table AND b.name = v.name \
         WHERE v.database = 'dump' AND v.table = {} ORDER BY v.position",
        quote(table)
    )
}

/// Current watermark upper bound, computed on the server: `now() - lag`, minute-aligned.
pub(crate) fn now_hi(lag_secs: u64) -> String {
    format!("SELECT toInt64(intDiv(toUnixTimestamp(now()) - {lag_secs}, 60) * 60)")
}

pub(crate) fn kill_orphans() -> String {
    format!(
        "KILL QUERY WHERE Settings['log_comment'] = {} ASYNC SETTINGS kill_throw_if_noop = 0",
        quote(LOG_COMMENT)
    )
}

/// `column >= from AND column < to` for the bounded ends of `chunk`.
fn chunk_conditions(column: &str, chunk: Chunk) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(from) = chunk.from {
        parts.push(format!("{column} >= {from}"));
    }
    if let Some(to) = chunk.to {
        parts.push(format!("{column} < {to}"));
    }
    parts
}

/// A snapshot file: the whole table, or the `chunk` of a chunk column.
pub(crate) fn snapshot_export(
    sink: &Sink<'_>,
    table: &str,
    key: &str,
    chunk: Option<(&str, Chunk)>,
) -> String {
    let filter = chunk
        .map(|(column, chunk)| chunk_conditions(column, chunk))
        .filter(|c| !c.is_empty())
        .map_or_else(String::new, |c| format!(" WHERE {}", c.join(" AND ")));
    format!(
        "INSERT INTO FUNCTION {} SELECT {} FROM {}{filter} SETTINGS final = 1, {}",
        sink.target(key),
        sink.projection,
        view(table),
        sink.settings()
    )
}

/// The first `rows` rows of a table as a small Parquet file (see `TableState::sample`).
pub(crate) fn sample_export(named_collection: &str, table: &str, key: &str, rows: u64) -> String {
    format!(
        "INSERT INTO FUNCTION {} SELECT * FROM {} LIMIT {rows} SETTINGS {S3_SETTINGS}, {PARQUET_SETTINGS}",
        target(named_collection, LakeFormat::Parquet, key),
        view(table)
    )
}

/// Values of `column` that cut `chunk` of a snapshot table into `parts` pieces of about equal
/// row counts (raw rows, no `FINAL`).
pub(crate) fn snapshot_chunk_bounds(
    table: &str,
    column: &str,
    chunk: Chunk,
    parts: usize,
) -> String {
    let conditions = chunk_conditions(column, chunk);
    let filter = if conditions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conditions.join(" AND "))
    };
    format!(
        "SELECT arrayMap(x -> toUInt64(x), quantilesExactLow({})({column})) FROM {}{filter}",
        quantile_levels(parts),
        view(table)
    )
}

pub(crate) fn delta_export(
    sink: &Sink<'_>,
    table: &str,
    key: &str,
    watermark: &str,
    lo: i64,
    hi: i64,
) -> String {
    format!(
        "INSERT INTO FUNCTION {} SELECT {} FROM {} \
         WHERE {watermark} > toDateTime({lo}) AND {watermark} <= toDateTime({hi}) \
         SETTINGS {}",
        sink.target(key),
        sink.projection,
        view(table),
        sink.settings()
    )
}

/// Which rows of one partition a base file holds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BaseRange<'a> {
    pub(crate) partition_expr: &'a str,
    pub(crate) partition: u64,
    pub(crate) chunk_column: &'a str,
    pub(crate) chunk: Chunk,
}

impl BaseRange<'_> {
    fn condition(&self) -> String {
        let Self {
            partition_expr,
            partition,
            chunk_column,
            chunk,
        } = *self;
        let mut parts = vec![format!("{partition_expr} = {partition}")];
        parts.extend(chunk_conditions(chunk_column, chunk));
        parts.join(" AND ")
    }
}

pub(crate) fn base_export(
    sink: &Sink<'_>,
    table: &str,
    key: &str,
    range: &BaseRange<'_>,
    watermark: &str,
    hi: i64,
) -> String {
    format!(
        "INSERT INTO FUNCTION {} SELECT {} FROM {} \
         WHERE {} AND {watermark} <= toDateTime({hi}) \
         SETTINGS final = 1, {}",
        sink.target(key),
        sink.projection,
        view(table),
        range.condition(),
        sink.settings()
    )
}

/// The quantile levels that cut a column into `parts` pieces of about equal row counts.
fn quantile_levels(parts: usize) -> String {
    (1..parts)
        .map(|i| {
            let millionths = i
                .saturating_mul(1_000_000)
                .checked_div(parts)
                .unwrap_or_default();
            format!("0.{millionths:06}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Values of the chunk column that cut `range` into `parts` pieces of about equal row counts.
/// Raw rows (no `FINAL`): one column of one partition, cheap, and duplicates barely shift it.
pub(crate) fn chunk_bounds(table: &str, range: &BaseRange<'_>, parts: usize) -> String {
    format!(
        "SELECT arrayMap(x -> toUInt64(x), quantilesExactLow({})({})) FROM {} WHERE {}",
        quantile_levels(parts),
        range.chunk_column,
        view(table),
        range.condition()
    )
}

/// Rows in `(lo, hi]` that are newer than their partition's base (`cutoffs`, partitions
/// without a base fall back to `lo`).
pub(crate) struct Residual<'a> {
    pub(crate) partition_expr: &'a str,
    pub(crate) watermark: &'a str,
    pub(crate) lo: i64,
    pub(crate) hi: i64,
    pub(crate) cutoffs: &'a BTreeMap<u64, i64>,
}

impl Residual<'_> {
    fn condition(&self) -> String {
        let Residual {
            partition_expr,
            watermark,
            lo,
            hi,
            cutoffs,
        } = *self;
        let cutoff = if cutoffs.is_empty() {
            lo.to_string()
        } else {
            let (ps, his): (Vec<String>, Vec<String>) = cutoffs
                .iter()
                .map(|(p, hi)| (p.to_string(), hi.to_string()))
                .unzip();
            format!(
                "transform(toUInt64({partition_expr}), [{}], [{}], toInt64({lo}))",
                ps.join(", "),
                his.join(", ")
            )
        };
        format!(
            "{watermark} > toDateTime({lo}) AND {watermark} <= toDateTime({hi}) \
             AND {watermark} > toDateTime({cutoff})"
        )
    }
}

pub(crate) fn residual_export(sink: &Sink<'_>, table: &str, key: &str, r: &Residual<'_>) -> String {
    format!(
        "INSERT INTO FUNCTION {} SELECT {} FROM {} WHERE {} SETTINGS {}",
        sink.target(key),
        sink.projection,
        view(table),
        r.condition(),
        sink.settings()
    )
}

/// Watermarks (unix seconds) that cut the rows of residual `r` into `parts` windows of about
/// equal row counts. Reads the watermark and partition columns of the window only.
pub(crate) fn residual_bounds(table: &str, r: &Residual<'_>, parts: usize) -> String {
    format!(
        "SELECT arrayMap(x -> toUInt64(toUnixTimestamp(x)), quantilesExactLow({})({})) FROM {} WHERE {}",
        quantile_levels(parts),
        r.watermark,
        view(table),
        r.condition()
    )
}

/// Row count of an uploaded file, served from the file's metadata.
pub(crate) fn file_rows(named_collection: &str, format: LakeFormat, key: &str) -> String {
    format!(
        "SELECT toInt64(count()) FROM {}",
        target(named_collection, format, key)
    )
}

/// `match_id` / `start_time` (unix seconds) bounds of an uploaded file; reads only those
/// two columns.
pub(crate) fn file_bounds(named_collection: &str, format: LakeFormat, key: &str) -> String {
    format!(
        "SELECT toUInt64(min(match_id)) AS min_match_id, toUInt64(max(match_id)) AS max_match_id, \
         toInt64(toUnixTimestamp(min(start_time))) AS min_start_time, \
         toInt64(toUnixTimestamp(max(start_time))) AS max_start_time FROM {}",
        target(named_collection, format, key)
    )
}

/// Rows per partition inside an uploaded file (only the partition column is read).
pub(crate) fn file_partition_counts(
    named_collection: &str,
    format: LakeFormat,
    key: &str,
    partition_expr: &str,
) -> String {
    format!(
        "SELECT toUInt64({partition_expr}) AS p, count() AS rows FROM {} GROUP BY p ORDER BY p",
        target(named_collection, format, key)
    )
}

/// Raw (non-FINAL) rows per partition in `ClickHouse`; reads one column, cheap.
pub(crate) fn table_partition_counts(table: &str, partition_expr: &str) -> String {
    format!(
        "SELECT toUInt64({partition_expr}) AS p, count() AS rows FROM {} GROUP BY p ORDER BY p",
        view(table)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parquet() -> Sink<'static> {
        Sink::new("r2_dump", LakeFormat::Parquet, "t", &[])
    }

    fn column(name: &str, ch_type: &str) -> Column {
        Column {
            name: name.to_owned(),
            ch_type: ch_type.to_owned(),
            comment: None,
        }
    }

    #[test]
    fn residual_uses_per_partition_cutoffs() {
        let sql = residual_export(
            &parquet(),
            "match_player",
            "v1/x.parquet",
            &Residual {
                partition_expr: "intDiv(match_id, 1000000)",
                watermark: "created_at",
                lo: 100,
                hi: 200,
                cutoffs: &BTreeMap::from([(5, 150), (7, 120)]),
            },
        );
        assert!(sql.contains(
            "transform(toUInt64(intDiv(match_id, 1000000)), [5, 7], [150, 120], toInt64(100))"
        ));
        assert!(sql.contains("created_at > toDateTime(100) AND created_at <= toDateTime(200)"));
        assert!(sql.starts_with("INSERT INTO FUNCTION s3(r2_dump, filename = 'v1/x.parquet')"));
        let bounds = residual_bounds(
            "match_player",
            &Residual {
                partition_expr: "intDiv(match_id, 1000000)",
                watermark: "created_at",
                lo: 100,
                hi: 200,
                cutoffs: &BTreeMap::new(),
            },
            4,
        );
        assert!(bounds.starts_with(
            "SELECT arrayMap(x -> toUInt64(toUnixTimestamp(x)), quantilesExactLow(0.250000, 0.500000, 0.750000)(created_at)) FROM dump.`match_player` WHERE created_at > toDateTime(100)"
        ));
        assert!(bounds.ends_with("AND created_at > toDateTime(100)"));
    }

    #[test]
    fn base_ranges_bound_the_chunk_column() {
        let range = BaseRange {
            partition_expr: "intDiv(match_id, 1000000)",
            partition: 7,
            chunk_column: "match_id",
            chunk: Chunk::default(),
        };
        let sql = base_export(&parquet(), "match_player", "k", &range, "created_at", 9);
        assert!(sql.contains(
            "WHERE intDiv(match_id, 1000000) = 7 AND created_at <= toDateTime(9) SETTINGS final = 1"
        ));
        let range = BaseRange {
            chunk: Chunk {
                from: Some(7_250_000),
                to: Some(7_500_000),
            },
            ..range
        };
        let sql = base_export(&parquet(), "match_player", "k", &range, "created_at", 9);
        assert!(sql.contains(
            "WHERE intDiv(match_id, 1000000) = 7 AND match_id >= 7250000 AND match_id < 7500000 AND"
        ));
        let bounds = chunk_bounds("match_player", &range, 3);
        assert!(bounds.contains("quantilesExactLow(0.333333, 0.666666)(match_id)"));
        assert!(
            bounds.contains("FROM dump.`match_player` WHERE intDiv(match_id, 1000000) = 7 AND")
        );
        assert!(chunk_bounds("t", &range, 2).contains("quantilesExactLow(0.500000)"));
    }

    #[test]
    fn snapshots_split_on_their_chunk_column() {
        let whole = snapshot_export(&parquet(), "steam_profiles", "k", None);
        assert!(whole.contains("SELECT * FROM dump.`steam_profiles` SETTINGS final = 1,"));
        assert_eq!(
            whole,
            snapshot_export(
                &parquet(),
                "steam_profiles",
                "k",
                Some(("account_id", Chunk::default()))
            )
        );
        let chunk = Chunk {
            from: Some(10),
            to: Some(20),
        };
        let part = snapshot_export(
            &parquet(),
            "steam_profiles",
            "k",
            Some(("account_id", chunk)),
        );
        assert!(part.contains(
            "FROM dump.`steam_profiles` WHERE account_id >= 10 AND account_id < 20 SETTINGS final = 1,"
        ));
        assert_eq!(
            snapshot_chunk_bounds("steam_profiles", "account_id", Chunk::default(), 2),
            "SELECT arrayMap(x -> toUInt64(x), quantilesExactLow(0.500000)(account_id)) FROM dump.`steam_profiles`"
        );
    }

    #[test]
    fn vortex_types_drop_what_the_readers_cannot_take() {
        for (from, to) in [
            ("UInt64", "UInt64"),
            ("DateTime", "DateTime64(6, 'UTC')"),
            ("DateTime('Europe/Berlin')", "DateTime64(6, 'UTC')"),
            ("DateTime64(3)", "DateTime64(6, 'UTC')"),
            ("Array(DateTime)", "Array(DateTime64(6, 'UTC'))"),
            ("Nullable(Enum8('X' = 1))", "Nullable(String)"),
            ("Enum8('a,b' = 1, 'c)' = 2, 'd\\'e' = 3)", "String"),
            ("Array(Enum16('Team0' = 0, 'Team1' = 1))", "Array(String)"),
            (
                "Map(LowCardinality(String), Array(Int32))",
                "Array(Tuple(key LowCardinality(String), value Array(Int32)))",
            ),
            (
                "Map(UInt32, Int32)",
                "Array(Tuple(key UInt32, value Int32))",
            ),
            (
                "Array(Tuple(Float32, Float32, Float32))",
                "Array(Tuple(Float32, Float32, Float32))",
            ),
            (
                "Tuple(a UInt8, b Enum8('x' = 1))",
                "Tuple(a UInt8, b String)",
            ),
            (
                "Array(LowCardinality(UInt32))",
                "Array(LowCardinality(UInt32))",
            ),
            ("Nested(", "Nested("),
        ] {
            assert_eq!(vortex_type(from), to, "{from}");
        }
    }

    #[test]
    fn vortex_exports_cast_only_what_needs_it() {
        let columns = [
            column("match_id", "UInt64"),
            column("start_time", "DateTime"),
            column("team", "Enum8('Team0' = 0, 'Team1' = 1)"),
            column("account_id", "UInt32"),
        ];
        assert_eq!(projection(LakeFormat::Parquet, &columns), "*");
        assert_eq!(
            projection(LakeFormat::Vortex, &columns),
            "* REPLACE (CAST(`start_time` AS DateTime64(6, 'UTC')) AS `start_time`, \
             CAST(`team` AS String) AS `team`)"
        );
        assert_eq!(projection(LakeFormat::Vortex, &columns[..1]), "*");
        let sink = Sink::new("r2_dump", LakeFormat::Vortex, "match_player", &columns);
        let sql = delta_export(&sink, "match_player", "v2/x.vortex", "created_at", 1, 2);
        assert!(
            sql.starts_with(
                "INSERT INTO FUNCTION s3(r2_dump, filename = 'v2/x.vortex', format = 'Vortex') SELECT * REPLACE (CAST("
            ),
            "{sql}"
        );
        assert!(
            sql.contains(
                "output_format_vortex_compression = 'compact', output_format_vortex_parallel_encoding = 1"
            ),
            "{sql}"
        );
        // Only the overridden columns the table has.
        assert!(
            sql.contains("output_format_vortex_compression_by_column = {'account_id': 'default'}"),
            "{sql}"
        );
        let other = Sink::new("r2_dump", LakeFormat::Vortex, "steam_profiles", &columns);
        assert!(
            !other.settings().contains("by_column"),
            "{}",
            other.settings()
        );
        assert!(!sql.contains("parquet"), "{sql}");
        assert!(
            file_rows("r2_dump", LakeFormat::Vortex, "v2/x.vortex")
                .ends_with("FROM s3(r2_dump, filename = 'v2/x.vortex', format = 'Vortex')")
        );
        let sample = sample_export("r2_dump", "match_player", "v2/s.parquet", 100);
        assert!(
            sample.contains("SELECT * FROM dump.`match_player` LIMIT 100 SETTINGS"),
            "{sample}"
        );
        assert!(
            sample.contains("output_format_parquet_compression_method"),
            "{sample}"
        );
    }

    #[test]
    fn quoting_escapes_single_quotes() {
        assert_eq!(quote("a'b"), "'a\\'b'");
        assert!(columns("t").contains("v.table = 't'"));
    }
}
