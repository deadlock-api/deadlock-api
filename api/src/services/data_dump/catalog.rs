//! Builds the catalog readers attach: for the Parquet lake the `DuckLake` catalog
//! (`ATTACH 'ducklake:https://data.deadlock-api.com/v1/catalog.ducklake' (READ_ONLY)`), for the
//! Vortex lake a plain `DuckDB` database of views (see [`build_vortex`]).
//!
//! `DuckLake` refuses an `https://` `DATA_PATH` (it wants to create the directory), so the
//! catalog is created with a dummy local data path and every file is registered by an absolute
//! path. Readers then need nothing but `httpfs`.
//!
//! Registering a file reads its parquet footer. Through the public domain, a footer of a file
//! the edge has not cached waits for Cloudflare to pull the whole object from R2 first (~10 s
//! per ~380 MB base file), which made the build take 10–70 minutes. So the footers are read
//! from R2's S3 API instead, all at once up front, into a staging catalog whose `s3://` paths
//! are then rewritten to the public URLs and copied into the published file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use duckdb::{Config, Connection, params};
use tracing::warn;

use super::manifest::{
    Column, FileEntry, FileKind, Manifest, PolicyKind, TableState, TableStatus, ViewState,
};
use super::{DumpError, asset_views};

fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn sql_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// The lake bucket's S3 API, where the build reads parquet footers.
#[derive(Clone)]
pub(crate) struct FooterSource {
    /// `https://<account>.r2.cloudflarestorage.com`, or an override such as a local `http://`
    /// endpoint.
    pub(crate) endpoint: String,
    pub(crate) bucket: String,
    pub(crate) access_key_id: String,
    pub(crate) secret_access_key: String,
}

impl FooterSource {
    fn prefix(&self) -> String {
        format!("s3://{}/", self.bucket)
    }

    fn path(&self, key: &str) -> String {
        format!("{}{key}", self.prefix())
    }

    /// A temporary (in-memory) secret, so the credentials never reach the catalog file.
    fn create_secret_sql(&self) -> String {
        let (use_ssl, host) = self.endpoint.strip_prefix("https://").map_or_else(
            || {
                let host = self.endpoint.strip_prefix("http://");
                (false, host.unwrap_or(&self.endpoint))
            },
            |host| (true, host),
        );
        format!(
            "CREATE SECRET lake_footers (TYPE s3, KEY_ID {}, SECRET {}, ENDPOINT {}, \
             REGION 'auto', URL_STYLE 'path', USE_SSL {use_ssl}, SCOPE {});",
            sql_str(&self.access_key_id),
            sql_str(&self.secret_access_key),
            sql_str(host.trim_end_matches('/')),
            sql_str(&self.prefix()),
        )
    }
}

pub(crate) struct BuiltCatalog {
    pub(crate) path: PathBuf,
    pub(crate) duckdb_version: String,
    /// What the manifest lists as `views`.
    pub(crate) views: BTreeMap<String, ViewState>,
}

/// Writes the catalog for every ready table into `dir` and returns its path. Blocking.
pub(crate) fn build(
    dir: &Path,
    manifest: &Manifest,
    source: &FooterSource,
) -> Result<BuiltCatalog, DumpError> {
    std::fs::create_dir_all(dir)?;
    let staging_path = dir.join("staging.ducklake");
    let catalog_path = dir.join("catalog.ducklake");
    let data_path = dir.join("data");
    let config = Config::default()
        .with(
            "extension_directory",
            dir.join("extensions").to_string_lossy(),
        )?
        .with("temp_directory", dir.join("tmp").to_string_lossy())?;
    let conn = Connection::open_in_memory_with_flags(config)?;
    // The prefetch fills the external file cache (footers) and the HTTP metadata cache (HEAD),
    // so registering a file needs no request.
    conn.execute_batch(
        "INSTALL ducklake; INSTALL httpfs; LOAD ducklake; LOAD httpfs;
         SET http_retries = 5; SET http_retry_wait_ms = 500;
         SET enable_external_file_cache = true; SET enable_http_metadata_cache = true;",
    )?;
    conn.execute_batch(&source.create_secret_sql())?;
    let duckdb_version: String = conn.query_row("SELECT version()", [], |row| row.get(0))?;
    conn.execute_batch(&format!(
        "ATTACH 'ducklake:{}' AS lake (DATA_PATH {});",
        staging_path.to_string_lossy().replace('\'', "''"),
        sql_str(&format!("{}/", data_path.to_string_lossy()))
    ))?;

    let ready = manifest
        .tables
        .iter()
        .filter(|(_, t)| t.status == TableStatus::Ready)
        .collect::<Vec<_>>();
    prefetch_footers(&conn, &ready, source);
    for (name, table) in ready {
        register_table(&conn, name, table, source)?;
    }
    asset_views::register(&conn)?;
    let views = catalog_views(&conn)?;
    conn.execute_batch("DETACH lake;")?;
    conn.close().map_err(|(_, e)| e)?;

    publish(
        &staging_path,
        &catalog_path,
        &source.prefix(),
        &format!("{}/", manifest.public_url),
    )?;
    Ok(BuiltCatalog {
        path: catalog_path,
        duckdb_version,
        views,
    })
}

/// Writes the Vortex lake's catalog into `dir` and returns its path. Blocking.
///
/// A plain `DuckDB` database that stock clients attach over HTTPS
/// (`ATTACH 'https://data.deadlock-api.com/v2/catalog.duckdb' AS lake (READ_ONLY)`, after
/// `INSTALL vortex; LOAD vortex`): a view per table over `read_vortex` of its published files
/// (one branch per schema, `UNION ALL BY NAME`), the `<table>_latest` views, the
/// `assets.*` views, column comments, and a `files` table with the manifest's per-file
/// bounds for readers that pick files themselves. `read_vortex` binds from the first file
/// of a list, so creating a view reads one footer per schema group through the public URL.
pub(crate) fn build_vortex(dir: &Path, manifest: &Manifest) -> Result<BuiltCatalog, DumpError> {
    std::fs::create_dir_all(dir)?;
    let catalog_path = dir.join("catalog.duckdb");
    let config = Config::default()
        .with(
            "extension_directory",
            dir.join("extensions").to_string_lossy(),
        )?
        .with("temp_directory", dir.join("tmp").to_string_lossy())?;
    let conn = Connection::open_in_memory_with_flags(config)?;
    conn.execute_batch(
        "INSTALL vortex; INSTALL httpfs; LOAD vortex; LOAD httpfs;
         SET http_retries = 5; SET http_retry_wait_ms = 500;",
    )?;
    let duckdb_version: String = conn.query_row("SELECT version()", [], |row| row.get(0))?;
    conn.execute_batch(&format!(
        "ATTACH {} AS lake;",
        sql_str(&catalog_path.to_string_lossy())
    ))?;
    for (name, table) in manifest
        .tables
        .iter()
        .filter(|(_, t)| t.status == TableStatus::Ready)
    {
        register_vortex_table(&conn, name, table, &manifest.public_url)?;
    }
    create_files_table(&conn, manifest)?;
    asset_views::register(&conn)?;
    let mut views = catalog_views(&conn)?;
    // A table's own view lists every file URL; the manifest has those already.
    views.retain(|name, _| !manifest.tables.contains_key(name));
    conn.execute_batch("CHECKPOINT lake; DETACH lake;")?;
    conn.close().map_err(|(_, e)| e)?;
    let wal = catalog_path.with_extension("duckdb.wal");
    if let Err(e) = std::fs::remove_file(&wal)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!("data dump: failed to remove {wal:?}: {e}");
    }
    Ok(BuiltCatalog {
        path: catalog_path,
        duckdb_version,
        views,
    })
}

/// The `match_id` and `start_time` range of base files, from the manifest's bounds.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    min_match_id: u64,
    max_match_id: u64,
    min_start_time: i64,
    max_start_time: i64,
}

impl Bounds {
    /// The bounds of a base file that has all four; `None` for any other file.
    fn of(file: &FileEntry) -> Option<Self> {
        if file.kind != FileKind::Base {
            return None;
        }
        Some(Self {
            min_match_id: file.min_match_id?,
            max_match_id: file.max_match_id?,
            min_start_time: file.min_start_time?,
            max_start_time: file.max_start_time?,
        })
    }

    fn union(self, other: Self) -> Self {
        Self {
            min_match_id: self.min_match_id.min(other.min_match_id),
            max_match_id: self.max_match_id.max(other.max_match_id),
            min_start_time: self.min_start_time.min(other.min_start_time),
            max_start_time: self.max_start_time.max(other.max_start_time),
        }
    }
}

/// The `SELECT` of a Vortex table's view over `files` (served under `public_url`):
/// `read_vortex` needs every file of a list to have the first one's columns, so files are
/// grouped by their column count, the widest group first (its column order wins), joined
/// `UNION ALL BY NAME` (older files get `NULL` for columns added after them). Newest file
/// first in each group. `None` without files.
///
/// Base files with bounds are grouped per partition too, behind a `WHERE` on the partition's
/// `match_id` and `start_time` range. Every row of the group passes it, and when a query's
/// filter on either column contradicts it, `DuckDB` drops the group without opening its files:
/// a plain list makes a filtered query open every file of the table.
fn vortex_select(files: &[&FileEntry], public_url: &str) -> Option<String> {
    /// A group of files: the widest column count first, then the unbounded files (`None`),
    /// then each bounded partition.
    type GroupKey = (core::cmp::Reverse<Option<u32>>, Option<u64>);
    let mut groups: BTreeMap<GroupKey, Vec<&FileEntry>> = BTreeMap::new();
    for file in files {
        let partition = Bounds::of(file).and(file.partition);
        groups
            .entry((core::cmp::Reverse(file.columns), partition))
            .or_default()
            .push(file);
    }
    let selects: Vec<String> = groups
        .into_iter()
        .map(|((_, partition), mut group)| {
            group.sort_by(|a, b| b.built_at.cmp(&a.built_at).then_with(|| a.key.cmp(&b.key)));
            let urls: Vec<String> = group
                .iter()
                .map(|f| sql_str(&format!("{public_url}/{}", f.key)))
                .collect();
            let select = format!("SELECT * FROM read_vortex([{}])", urls.join(", "));
            let bounds = partition.and_then(|_| {
                group
                    .iter()
                    .copied()
                    .filter_map(Bounds::of)
                    .reduce(Bounds::union)
            });
            match bounds {
                Some(b) => format!(
                    "{select} WHERE match_id BETWEEN {} AND {} \
                     AND start_time BETWEEN to_timestamp({}) AND to_timestamp({})",
                    b.min_match_id, b.max_match_id, b.min_start_time, b.max_start_time
                ),
                None => select,
            }
        })
        .collect();
    (!selects.is_empty()).then(|| selects.join(" UNION ALL BY NAME "))
}

/// Creates the view of table `name` in the attached `lake`, its column comments and, for
/// incremental tables with deltas, the `<name>_latest` view.
fn register_vortex_table(
    conn: &Connection,
    name: &str,
    table: &TableState,
    public_url: &str,
) -> Result<(), DumpError> {
    let files = table.published_files();
    let Some(select) = vortex_select(&files, public_url) else {
        return Ok(());
    };
    let ident = sql_ident(name);
    conn.execute_batch(&format!("CREATE VIEW lake.{ident} AS {select};"))?;
    comment_columns(conn, name, table);
    create_latest_view(
        conn,
        name,
        table,
        files.iter().any(|f| f.kind != FileKind::Base),
    );
    Ok(())
}

/// Copies the manifest's column comments onto `lake.<name>`. Best effort.
fn comment_columns(conn: &Connection, name: &str, table: &TableState) {
    let ident = sql_ident(name);
    for column in table.columns.iter().filter(|c| c.comment.is_some()) {
        let sql = format!(
            "COMMENT ON COLUMN lake.{ident}.{} IS {};",
            sql_ident(&column.name),
            sql_str(column.comment.as_deref().unwrap_or_default())
        );
        if let Err(e) = conn.execute_batch(&sql) {
            warn!(
                "data dump: could not comment column {name}.{}: {e}",
                column.name
            );
        }
    }
}

/// The `<name>_latest` view over `lake.<name>` of an incremental table that has increments.
/// Best effort.
fn create_latest_view(conn: &Connection, name: &str, table: &TableState, has_increments: bool) {
    let (PolicyKind::Incremental, Some(watermark), true) =
        (table.policy, &table.watermark, has_increments)
    else {
        return;
    };
    // Delta files can carry a newer version of a row already in a base file; this view
    // resolves them the way ClickHouse's FINAL does. `start_time` is constant per
    // (match_id, account_id); listing it in the partition key lets DuckDB push
    // filters on it through the window instead of scanning the whole table.
    let latest = sql_ident(&format!("{name}_latest"));
    let view = format!(
        "CREATE VIEW lake.{latest} AS SELECT * FROM lake.{} \
         QUALIFY row_number() OVER (PARTITION BY match_id, account_id, start_time ORDER BY {} DESC) = 1;",
        sql_ident(name),
        sql_ident(watermark)
    );
    if let Err(e) = conn.execute_batch(&view) {
        warn!("data dump: could not create {name}_latest view in the catalog: {e}");
    } else if let Err(e) = conn.execute_batch(&format!(
        "COMMENT ON VIEW lake.{latest} IS {};",
        sql_str(&format!(
            "{name} with duplicates resolved: only the newest {watermark} row per (match_id, account_id) \
             is kept. Slower than {name}; use it when exact counts matter."
        ))
    )) {
        warn!("data dump: could not comment the {name}_latest view: {e}");
    }
}

/// `lake.files`: every published file of the ready tables with its URL and the manifest's
/// bounds, so readers can pick the files of a `match_id` or `start_time` range themselves.
fn create_files_table(conn: &Connection, manifest: &Manifest) -> Result<(), DumpError> {
    conn.execute_batch(
        "CREATE TABLE lake.files (
            table_name VARCHAR, url VARCHAR, kind VARCHAR, generation UINTEGER, \"partition\" UBIGINT,
            lo TIMESTAMPTZ, hi TIMESTAMPTZ, \"rows\" UBIGINT, bytes UBIGINT,
            min_match_id UBIGINT, max_match_id UBIGINT,
            min_start_time TIMESTAMPTZ, max_start_time TIMESTAMPTZ, built_at TIMESTAMPTZ, \"columns\" UINTEGER);
         COMMENT ON TABLE lake.files IS 'Every data file of the tables'' views, with what it holds. \
            To read only the files of a match_id range: SET VARIABLE f = (SELECT list(url) FROM lake.files \
            WHERE table_name = ''match_player'' AND (kind <> ''base'' OR (min_match_id <= 105000099 AND max_match_id >= 105000000))); \
            SELECT ... FROM read_vortex(getvariable(''f'')). Delta and residual files have no bounds: keep them. \
            read_vortex needs every file of a list to have the same columns: files with the same columns value do; \
            combine the lists of different values with UNION ALL BY NAME, as the table views do.';",
    )?;
    let mut insert = conn.prepare(
        "INSERT INTO lake.files VALUES (?, ?, ?, ?, ?, to_timestamp(?), to_timestamp(?), ?, ?, ?, ?, \
         to_timestamp(?), to_timestamp(?), ?::TIMESTAMPTZ, ?)",
    )?;
    conn.execute_batch("BEGIN;")?;
    for (name, table) in manifest
        .tables
        .iter()
        .filter(|(_, t)| t.status == TableStatus::Ready)
    {
        for f in table.published_files() {
            let kind = match f.kind {
                FileKind::Base => "base",
                FileKind::Delta => "delta",
                FileKind::Residual => "residual",
                FileKind::Snapshot => "snapshot",
            };
            insert.execute(params![
                name,
                format!("{}/{}", manifest.public_url, f.key),
                kind,
                f.generation,
                f.partition,
                f.lo,
                f.hi,
                f.rows,
                f.bytes,
                f.min_match_id,
                f.max_match_id,
                f.min_start_time,
                f.max_start_time,
                f.built_at.to_rfc3339(),
                f.columns,
            ])?;
        }
    }
    conn.execute_batch("COMMIT;")?;
    Ok(())
}

/// The views of the attached `lake` by `<schema>.<name>` (`<name>` in `main`), each with the
/// `SELECT` the catalog stores (`DuckLake` drops the catalog name from its references) and the
/// columns it was bound with.
fn catalog_views(conn: &Connection) -> Result<BTreeMap<String, ViewState>, DumpError> {
    let mut views = BTreeMap::new();
    let mut stmt = conn.prepare(
        "SELECT schema_name, view_name, sql, comment FROM duckdb_views() \
         WHERE database_name = 'lake' AND NOT internal ORDER BY schema_name, view_name",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut columns = conn.prepare(
        "SELECT column_name, data_type, comment FROM duckdb_columns() \
         WHERE database_name = 'lake' AND schema_name = ? AND table_name = ? ORDER BY column_index",
    )?;
    for (schema, name, create, comment) in rows {
        let Some(sql) = view_select(&create) else {
            warn!("data dump: cannot read the SELECT of catalog view {schema}.{name}: {create}");
            continue;
        };
        let columns = columns
            .query_map([&schema, &name], |row| {
                Ok(Column {
                    name: row.get(0)?,
                    ch_type: row.get(1)?,
                    comment: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let key = if schema == "main" {
            name
        } else {
            format!("{schema}.{name}")
        };
        views.insert(
            key,
            ViewState {
                sql: sql.to_owned(),
                comment,
                columns,
            },
        );
    }
    Ok(views)
}

/// The `SELECT` of a `CREATE VIEW <name> AS <select>;` statement as `duckdb_views()` prints it.
fn view_select(create: &str) -> Option<&str> {
    let (_, select) = create.strip_prefix("CREATE VIEW ")?.split_once(" AS ")?;
    Some(select.trim_end().trim_end_matches(';').trim_end())
}

/// One multi-threaded read of every footer (~25 s for ~900 files) instead of one round trip
/// per file while registering. Best effort: without it, registering reads each footer itself.
fn prefetch_footers(conn: &Connection, tables: &[(&String, &TableState)], source: &FooterSource) {
    let paths = tables
        .iter()
        .flat_map(|(_, t)| t.published_files())
        .map(|f| sql_str(&source.path(&f.key)))
        .collect::<Vec<_>>();
    if !paths.is_empty()
        && let Err(e) = conn.execute_batch(&format!(
            "SELECT count(*) FROM parquet_file_metadata([{}]);",
            paths.join(",")
        ))
    {
        warn!("data dump: catalog footer prefetch failed, registering files one by one: {e}");
    }
}

/// Creates `name` in the attached `lake` with all its published files, column comments and,
/// for incremental tables with deltas, the `<name>_latest` view.
fn register_table(
    conn: &Connection,
    name: &str,
    table: &TableState,
    source: &FooterSource,
) -> Result<(), DumpError> {
    let mut files = table.published_files();
    // Newest file first: with additive schema changes it carries the complete column set.
    files.sort_by_key(|f| core::cmp::Reverse(f.built_at));
    let Some(newest) = files.first() else {
        return Ok(());
    };
    let ident = sql_ident(name);
    // One snapshot per table instead of one per file: per-file commits cost ~70 ms each at
    // ~900 files.
    conn.execute_batch("BEGIN;")?;
    conn.execute_batch(&format!(
        "CREATE TABLE lake.{ident} AS SELECT * FROM read_parquet({}) WHERE 1 = 0;",
        sql_str(&source.path(&newest.key))
    ))?;
    for file in &files {
        conn.execute_batch(&format!(
            "CALL ducklake_add_data_files('lake', {}, {}, allow_missing => true);",
            sql_str(name),
            sql_str(&source.path(&file.key))
        ))?;
    }
    conn.execute_batch("COMMIT;")?;
    // Outside the transaction: a failed statement would abort it.
    comment_columns(conn, name, table);
    create_latest_view(
        conn,
        name,
        table,
        files.iter().any(|f| f.kind != FileKind::Base),
    );
    Ok(())
}

/// Writes the staging catalog to `catalog_path` with every file at its public URL.
fn publish(
    staging_path: &Path,
    catalog_path: &Path,
    s3_prefix: &str,
    public_prefix: &str,
) -> Result<(), DumpError> {
    let meta = Connection::open_in_memory()?;
    meta.execute_batch(&format!(
        "ATTACH {} AS staging; ATTACH {} AS published; USE staging;",
        sql_str(&staging_path.to_string_lossy()),
        sql_str(&catalog_path.to_string_lossy()),
    ))?;
    publish_paths(&meta, s3_prefix, public_prefix)?;
    // A fresh file: the UPDATE leaves the old `s3://` values behind in dead blocks (~3 MB).
    // The checkpoint folds the write-ahead log into it so readers get a single object.
    meta.execute_batch(
        "COPY FROM DATABASE staging TO published; CHECKPOINT published;
         USE memory; DETACH published; DETACH staging;",
    )?;
    meta.close().map_err(|(_, e)| e)?;
    let wal = catalog_path.with_extension("ducklake.wal");
    if let Err(e) = std::fs::remove_file(&wal)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        warn!("data dump: failed to remove {wal:?}: {e}");
    }
    Ok(())
}

/// Points every registered file at its public URL instead of the S3 path it was read from.
/// Fails if any path is left that readers could not open.
fn publish_paths(meta: &Connection, s3_prefix: &str, public_prefix: &str) -> Result<(), DumpError> {
    // `substr` is 1-based.
    let rest_from = i64::try_from(s3_prefix.chars().count())
        .unwrap_or(i64::MAX)
        .saturating_add(1);
    meta.execute(
        "UPDATE ducklake_data_file SET path = ? || substr(path, ?) WHERE starts_with(path, ?)",
        params![public_prefix, rest_from, s3_prefix],
    )?;
    let unpublished: i64 = meta.query_row(
        "SELECT count(*) FROM ducklake_data_file WHERE NOT starts_with(path, ?)",
        [public_prefix],
        |row| row.get(0),
    )?;
    if unpublished == 0 {
        Ok(())
    } else {
        Err(DumpError::CatalogPaths(unpublished))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::assert_matches;

    fn source(endpoint: &str) -> FooterSource {
        FooterSource {
            endpoint: endpoint.to_owned(),
            bucket: "lake".to_owned(),
            access_key_id: "id".to_owned(),
            secret_access_key: "se'cret".to_owned(),
        }
    }

    #[test]
    fn view_select_strips_the_create_statement() {
        assert_eq!(
            view_select("CREATE VIEW assets.heroes AS SELECT * FROM read_json('x');"),
            Some("SELECT * FROM read_json('x')")
        );
        assert_eq!(
            view_select("CREATE VIEW t_latest AS SELECT * FROM t QUALIFY (a AS b) = 1;"),
            Some("SELECT * FROM t QUALIFY (a AS b) = 1")
        );
        assert_eq!(view_select("SELECT 1"), None);
    }

    /// Installs the ducklake extension: `cargo test -p deadlock-api catalog_views -- --ignored`.
    #[test]
    #[ignore = "downloads the ducklake extension"]
    fn catalog_views_reference_tables_unqualified() {
        let dir = std::env::temp_dir().join(format!("catalog-views-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "INSTALL ducklake; LOAD ducklake;
             ATTACH 'ducklake:{}/c.ducklake' AS lake (DATA_PATH '{}/data/');
             CREATE TABLE lake.t AS SELECT 1::INTEGER AS a, 'x' AS b;
             CREATE VIEW lake.t_latest AS SELECT * FROM lake.t QUALIFY row_number() OVER (PARTITION BY a ORDER BY b DESC) = 1;
             CREATE SCHEMA lake.assets;
             CREATE VIEW lake.assets.v AS SELECT 2::UTINYINT AS c;
             COMMENT ON VIEW lake.assets.v IS 'a view';",
            dir.display(),
            dir.display()
        ))
        .unwrap();
        let views = catalog_views(&conn).unwrap();
        drop(conn);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(views.keys().collect::<Vec<_>>(), ["assets.v", "t_latest"]);
        let latest = &views["t_latest"];
        assert!(
            latest.sql.starts_with("SELECT * FROM t QUALIFY"),
            "{}",
            latest.sql
        );
        assert_eq!(
            latest
                .columns
                .iter()
                .map(|c| (c.name.as_str(), c.ch_type.as_str()))
                .collect::<Vec<_>>(),
            [("a", "INTEGER"), ("b", "VARCHAR")]
        );
        let v = &views["assets.v"];
        assert_eq!(v.comment.as_deref(), Some("a view"));
        assert_eq!(
            v.columns.first().map(|c| c.ch_type.as_str()),
            Some("UTINYINT")
        );
    }

    fn vortex_file(key: &str, kind: FileKind, columns: Option<u32>, age_secs: i64) -> FileEntry {
        FileEntry {
            key: key.to_owned(),
            kind,
            generation: 1,
            partition: None,
            lo: None,
            hi: Some(1),
            rows: 1,
            bytes: 1,
            rows_by_partition: BTreeMap::new(),
            built_at: chrono::Utc::now() - chrono::Duration::seconds(age_secs),
            min_match_id: None,
            max_match_id: None,
            min_start_time: None,
            max_start_time: None,
            columns,
        }
    }

    #[test]
    fn vortex_views_read_one_list_per_schema() {
        let old = vortex_file("t/old.vortex", FileKind::Base, Some(2), 20);
        let new = vortex_file("t/new.vortex", FileKind::Delta, Some(3), 0);
        let mid = vortex_file("t/mid.vortex", FileKind::Base, Some(2), 10);
        assert_eq!(
            vortex_select(&[&old, &new, &mid], "https://x").as_deref(),
            Some(
                "SELECT * FROM read_vortex(['https://x/t/new.vortex']) UNION ALL BY NAME \
                 SELECT * FROM read_vortex(['https://x/t/mid.vortex', 'https://x/t/old.vortex'])"
            )
        );
        assert_eq!(vortex_select(&[], "https://x"), None);
    }

    #[test]
    fn vortex_views_guard_each_partition_by_its_bounds() {
        let bounded = |key: &str, age_secs, match_ids: (u64, u64), start_times: (i64, i64)| {
            let mut file = vortex_file(key, FileKind::Base, Some(2), age_secs);
            file.partition = Some(7);
            file.min_match_id = Some(match_ids.0);
            file.max_match_id = Some(match_ids.1);
            file.min_start_time = Some(start_times.0);
            file.max_start_time = Some(start_times.1);
            file
        };
        let a = bounded("t/a.vortex", 0, (7_000_010, 7_500_000), (100, 200));
        let b = bounded("t/b.vortex", 10, (7_400_000, 7_999_999), (150, 300));
        let delta = vortex_file("t/d.vortex", FileKind::Delta, Some(2), 0);
        assert_eq!(
            vortex_select(&[&a, &b, &delta], "https://x").as_deref(),
            Some(
                "SELECT * FROM read_vortex(['https://x/t/d.vortex']) UNION ALL BY NAME \
                 SELECT * FROM read_vortex(['https://x/t/a.vortex', 'https://x/t/b.vortex']) \
                 WHERE match_id BETWEEN 7000010 AND 7999999 \
                 AND start_time BETWEEN to_timestamp(100) AND to_timestamp(300)"
            )
        );
    }

    /// Installs the vortex extension and reads the asset JSON:
    /// `cargo test -p deadlock-api build_vortex -- --ignored`.
    #[test]
    #[ignore = "downloads the vortex extension and the asset JSON"]
    fn build_vortex_catalog_attaches_without_the_writer() {
        let dir = std::env::temp_dir().join(format!("vortex-catalog-{}", uuid::Uuid::new_v4()));
        let data = dir.join("data");
        std::fs::create_dir_all(data.join("t")).unwrap();
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "INSTALL vortex; LOAD vortex;
             COPY (SELECT 1::UBIGINT AS match_id, 7::UINTEGER AS account_id, TIMESTAMPTZ '2026-01-01' AS start_time, 1::UBIGINT AS created_at)
                TO '{0}/t/a.vortex' (FORMAT vortex);
             COPY (SELECT 1::UBIGINT AS match_id, 7::UINTEGER AS account_id, TIMESTAMPTZ '2026-01-01' AS start_time, 2::UBIGINT AS created_at, 'x' AS added)
                TO '{0}/t/b.vortex' (FORMAT vortex);",
            data.display()
        ))
        .unwrap();
        drop(conn);
        let mut manifest = Manifest::empty(
            &data.to_string_lossy(),
            super::super::manifest::LakeFormat::Vortex,
        );
        let mut table = TableState::new(
            PolicyKind::Incremental,
            vec![Column {
                name: "added".to_owned(),
                ch_type: "String".to_owned(),
                comment: Some("added later".to_owned()),
            }],
        );
        table.status = TableStatus::Ready;
        table.generation = 1;
        table.watermark = Some("created_at".to_owned());
        table.files = vec![
            vortex_file("t/a.vortex", FileKind::Base, Some(3), 10),
            vortex_file("t/b.vortex", FileKind::Delta, Some(4), 0),
        ];
        manifest.tables.insert("t".to_owned(), table);

        let built = build_vortex(&dir.join("build"), &manifest).unwrap();
        assert!(!built.views.contains_key("t"));
        assert!(
            built.views.contains_key("t_latest"),
            "{:?}",
            built.views.keys()
        );
        assert!(built.views.keys().any(|v| v.starts_with("assets.")));

        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "LOAD vortex; ATTACH '{}' AS other (READ_ONLY);",
            built.path.display()
        ))
        .unwrap();
        let rows: (i64, i64, String) = conn
            .query_row(
                "SELECT count(*), count(added), (SELECT max(created_at)::VARCHAR FROM other.t_latest) FROM other.t",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(rows, (2, 1, "2".to_owned()));
        let files: i64 = conn
            .query_row(
                "SELECT count(*) FROM other.files WHERE table_name = 't' AND url LIKE '%.vortex'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(files, 2);
        let comment: Option<String> = conn
            .query_row(
                "SELECT comment FROM duckdb_columns() WHERE database_name = 'other' \
                 AND table_name = 't' AND column_name = 'added'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(comment.as_deref(), Some("added later"));
        drop(conn);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn secret_follows_the_endpoint_scheme() {
        let sql = source("https://acct.r2.cloudflarestorage.com/").create_secret_sql();
        assert!(
            sql.contains("ENDPOINT 'acct.r2.cloudflarestorage.com'"),
            "{sql}"
        );
        assert!(sql.contains("USE_SSL true"), "{sql}");
        assert!(sql.contains("SECRET 'se''cret'"), "{sql}");
        assert!(sql.contains("SCOPE 's3://lake/'"), "{sql}");
        let sql = source("http://localhost:9000").create_secret_sql();
        assert!(sql.contains("ENDPOINT 'localhost:9000'"), "{sql}");
        assert!(sql.contains("USE_SSL false"), "{sql}");
    }

    fn data_files(paths: &[&str]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE ducklake_data_file (path VARCHAR);")
            .unwrap();
        for path in paths {
            conn.execute("INSERT INTO ducklake_data_file VALUES (?)", [path])
                .unwrap();
        }
        conn
    }

    #[test]
    fn publish_paths_rewrites_the_s3_prefix() {
        let conn = data_files(&[
            "s3://lake/v1/tables/a/x.parquet",
            "s3://lake/v1/tables/b/y.parquet",
        ]);
        publish_paths(&conn, "s3://lake/", "https://data.example.com/").unwrap();
        let mut stmt = conn
            .prepare("SELECT path FROM ducklake_data_file ORDER BY path")
            .unwrap();
        let paths = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            paths,
            [
                "https://data.example.com/v1/tables/a/x.parquet",
                "https://data.example.com/v1/tables/b/y.parquet",
            ]
        );
    }

    #[test]
    fn publish_paths_fails_on_a_foreign_path() {
        let conn = data_files(&["s3://lake/v1/a.parquet", "s3://other/v1/b.parquet"]);
        let err = publish_paths(&conn, "s3://lake/", "https://data.example.com/").unwrap_err();
        assert_matches!(err, DumpError::CatalogPaths(1));
    }
}
