//! The public data lake (the Vortex dumps on R2) as a read-only `DuckDB` catalog,
//! refreshed from the dump manifest, for `/v1/sql` and the MCP server.

pub(crate) mod json;

use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwapOption;
use arrow_duckdb::array::UInt32Array;
use arrow_duckdb::compute::take_record_batch;
use duckdb::arrow::datatypes::SchemaRef;
use duckdb::arrow::record_batch::RecordBatch;
use duckdb::{AccessMode, Config, Connection};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::context::McpSnapshotConfig;
use crate::services::data_dump::manifest::{
    CATALOG_EXTENSION, DATA_EXTENSION, Manifest, PolicyKind, TableStatus,
};

pub(crate) const DATABASE: &str = "deadlock";
pub(crate) const SCHEMA: &str = "main";
pub(crate) const MAX_ROWS: usize = 1024;
/// Arrow memory a query result may hold in the API process, whatever its row cap: rows are
/// cut off past it, so a few huge values cannot exhaust the memory outside `DuckDB`'s limit.
const MAX_RESULT_BYTES: usize = 64 << 20;
/// Below the tool-call timeouts of MCP clients (about a minute): a query that outlives the
/// client only holds a query slot nobody is waiting on.
pub(crate) const QUERY_TIMEOUT: Duration = Duration::from_secs(45);
/// How long a query waits for a free slot before it is turned away as busy.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(10);
const REFRESH_INTERVAL: Duration = Duration::from_secs(300);
/// Was 16 until 2026-12-27: the API kept running into its 32 GB container limit, with glibc heaps
/// (probably `DuckDB` and its extensions, which allocate outside [`MEMORY_LIMIT`]) jumping by
/// several GB within a minute.
const MAX_CONCURRENT_QUERIES: usize = 4;
const MEMORY_LIMIT: &str = "6GB";
/// Remote Vortex scans wait on R2, not the CPU: more threads mean more requests in flight.
const THREADS: i64 = 16;
const MAX_TEMP_DIRECTORY_SIZE: &str = "8GB";
const PROBE_SQL: &str =
    "SELECT match_id FROM match_player WHERE start_time >= now() - INTERVAL 7 DAY LIMIT 1";
/// Where httpfs looks for the system CA bundle (Debian's first).
const CA_BUNDLES: [&str; 5] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

/// Whether `name` is a plain SQL identifier (`^[A-Za-z_][A-Za-z0-9_]*$`).
fn is_ident(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("Manifest fetch error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Manifest parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("DuckDB error: {0}")]
    DuckDb(#[from] duckdb::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Catalog build task failed: {0}")]
    Join(#[from] tokio::task::JoinError),
    #[error("The data lake manifest lists no ready table")]
    Empty,
    #[error("The data lake manifest has no catalog")]
    NoCatalog,
    #[error("Catalog mismatch: built {built:?}, expected {expected:?}")]
    Mismatch {
        built: Vec<String>,
        expected: Vec<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum QueryError {
    #[error("The snapshot catalog is still loading, retry in a few seconds")]
    NotReady,
    #[error(
        "Query timed out after {} seconds; filter `match_player` on `match_id` or `start_time`, select fewer columns, and query `match_player` instead of the slower `match_player_latest` where duplicate rows don't matter",
        QUERY_TIMEOUT.as_secs()
    )]
    Timeout,
    #[error("All query slots are busy with other queries, retry in a few seconds")]
    Busy,
    #[error("Query execution was cancelled")]
    Cancelled,
    /// The server failed, not the query: a panic, a poisoned lock or a closed semaphore.
    #[error("Query failed on the server: {0}")]
    Internal(String),
    #[error("Only read queries are allowed: SELECT, WITH, FROM, DESCRIBE, SHOW or SUMMARIZE")]
    NotReadOnly,
    #[error("Send one statement per query: only the last one would return its result")]
    MultipleStatements,
    #[error(transparent)]
    DuckDb(#[from] duckdb::Error),
}

pub(crate) struct ColumnInfo {
    pub(crate) name: String,
    pub(crate) data_type: String,
    pub(crate) nullable: bool,
    pub(crate) comment: Option<String>,
}

pub(crate) struct TableInfo {
    pub(crate) comment: String,
    pub(crate) columns: Vec<ColumnInfo>,
}

/// A read-only `DuckDB` database of views over one version of the data lake's catalog.
pub(crate) struct Snapshot {
    /// `Connection` is `!Sync`; queries clone their own connection under the lock.
    conn: Mutex<Connection>,
    dir: PathBuf,
    pub(crate) tables: BTreeMap<String, TableInfo>,
    /// Manifest version the views were built from.
    version: u64,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            warn!(
                "Failed to remove snapshot database {}: {e}",
                self.dir.display()
            );
        }
    }
}

#[cfg_attr(test, derive(Debug))]
pub(crate) struct QueryOutput {
    pub(crate) schema: SchemaRef,
    /// At most the `max_rows` the query ran with, and about `MAX_RESULT_BYTES`.
    pub(crate) batches: Vec<RecordBatch>,
    pub(crate) truncated: bool,
}

/// `DuckDB` views over the public data lake, rebuilt whenever its manifest changes.
///
/// Each rebuild downloads the lake's catalog (a plain `DuckDB` file of `read_vortex` views),
/// attaches it as `lake` and writes a fresh database file of annotated views over its tables,
/// then reopens that read-only, so user queries cannot create or modify anything. The Vortex
/// reader skips data inside each file by its zone maps.
pub(crate) struct SnapshotCatalog {
    http: reqwest::Client,
    manifest_url: String,
    work_dir: PathBuf,
    snapshot: ArcSwapOption<Snapshot>,
    query_permits: Arc<Semaphore>,
}

impl SnapshotCatalog {
    pub(crate) fn try_new(config: &McpSnapshotConfig) -> Result<Self, CatalogError> {
        let work_dir = std::env::temp_dir().join("deadlock-mcp");
        // Clears what a previous process left behind; a missing directory is the usual case.
        if let Err(e) = std::fs::remove_dir_all(&work_dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!("Failed to clear MCP work dir {}: {e}", work_dir.display());
        }
        std::fs::create_dir_all(&work_dir)?;
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()?,
            manifest_url: config.manifest_url.clone(),
            work_dir,
            snapshot: ArcSwapOption::empty(),
            query_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_QUERIES)),
        })
    }

    pub(crate) fn snapshot(&self) -> Option<Arc<Snapshot>> {
        self.snapshot.load_full()
    }

    pub(crate) fn spawn_refresh_loop(self: Arc<Self>) {
        tokio::spawn(async move {
            loop {
                match self.refresh().await {
                    Ok(true) => {
                        info!("MCP snapshot catalog rebuilt");
                        self.spawn_warm_up();
                    }
                    Ok(false) => debug!("MCP snapshot catalog unchanged"),
                    Err(e) => warn!("MCP snapshot catalog refresh failed: {e}"),
                }
                // Grafana alerts when these lines stop or turn into failures.
                match self.probe().await {
                    Ok(()) => info!("MCP probe ok"),
                    Err(e) => warn!("MCP probe failed: {e}"),
                }
                tokio::time::sleep(REFRESH_INTERVAL).await;
            }
        });
    }

    /// Runs `sql` on the current snapshot, keeping at most `max_rows` rows. The query is
    /// interrupted when it times out or `cancel` fires, e.g. because the client disconnected.
    pub(crate) async fn query(
        &self,
        sql: String,
        max_rows: usize,
        cancel: CancellationToken,
    ) -> Result<QueryOutput, QueryError> {
        let snapshot = self.snapshot().ok_or(QueryError::NotReady)?;
        let permit = tokio::select! {
            // A client that is already gone does not take a free slot.
            biased;
            () = cancel.cancelled() => return Err(QueryError::Cancelled),
            permit = self.acquire_slot() => permit?,
        };
        let now = tokio::time::Instant::now();
        // Adding a constant timeout of seconds to the current instant cannot overflow.
        let deadline = now.checked_add(QUERY_TIMEOUT).unwrap_or(now);
        let conn = snapshot
            .conn
            .lock()
            .map_err(|e| QueryError::Internal(e.to_string()))?
            .try_clone()?;
        let interrupt = conn.interrupt_handle();
        let cancelled = Arc::new(AtomicBool::new(false));
        let query_cancelled = Arc::clone(&cancelled);
        let mut task = tokio::task::spawn_blocking(move || {
            // Keeps the slot taken until an interrupted query has actually stopped and released
            // the database (locals drop in reverse order).
            let _permit = permit;
            let _snapshot = snapshot;
            run_cancellable_query(&conn, &sql, max_rows, &query_cancelled)
        });
        // Returns the result if the query finishes, else the reason it has to be interrupted.
        let error = tokio::select! {
            // A query that finished keeps its result, even at the deadline.
            biased;
            joined = &mut task => {
                return joined.map_err(|e| QueryError::Internal(e.to_string()))?;
            }
            () = tokio::time::sleep_until(deadline) => QueryError::Timeout,
            () = cancel.cancelled() => QueryError::Cancelled,
        };
        // `DuckDB` forgets an interrupt that arrives between statements, so the flag stops the
        // query there and the interrupt stops the statement running now.
        cancelled.store(true, Ordering::Relaxed);
        interrupt.interrupt();
        Err(error)
    }

    /// Fills the process-wide Vortex file cache from the current snapshot in the background
    /// (see [`warm_up`]). Without it the first filtered `match_player` query after a start
    /// reads every file's footer and zone maps itself: about 43 s against 2 s warm
    /// (2026-12-22), next to the 45 s query timeout. After an hourly rebuild only the new
    /// files are cold.
    fn spawn_warm_up(&self) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        tokio::spawn(async move {
            let started = tokio::time::Instant::now();
            match tokio::task::spawn_blocking(move || warm_up(&snapshot)).await {
                Ok(Ok(())) => info!(
                    secs = started.elapsed().as_secs(),
                    "MCP snapshot cache warmed"
                ),
                Ok(Err(e)) => warn!("MCP snapshot warm-up failed: {e}"),
                Err(e) => warn!("MCP snapshot warm-up failed: {e}"),
            }
        });
    }

    /// Runs a query that reads a remote `match_player` Vortex file, as most user queries do.
    async fn probe(&self) -> Result<(), QueryError> {
        let output = self
            .query(PROBE_SQL.to_owned(), 1, CancellationToken::new())
            .await?;
        if output.batches.iter().all(|b| b.num_rows() == 0) {
            return Err(QueryError::Internal(
                "no match_player rows in the last 7 days".to_owned(),
            ));
        }
        Ok(())
    }

    async fn acquire_slot(&self) -> Result<OwnedSemaphorePermit, QueryError> {
        // Timing out is all `Elapsed` reports, so it maps to `Busy` without losing detail.
        let Ok(acquired) = tokio::time::timeout(
            QUEUE_TIMEOUT,
            Arc::clone(&self.query_permits).acquire_owned(),
        )
        .await
        else {
            return Err(QueryError::Busy);
        };
        acquired.map_err(|e| QueryError::Internal(e.to_string()))
    }

    /// Rebuilds the catalog if the lake's manifest changed. Returns whether a rebuild happened.
    async fn refresh(&self) -> Result<bool, CatalogError> {
        let manifest: Manifest = self
            .http
            .get(&self.manifest_url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if self
            .snapshot()
            .is_some_and(|p| p.version == manifest.version)
        {
            return Ok(false);
        }
        let catalog = manifest.catalog.as_deref().ok_or(CatalogError::NoCatalog)?;
        let lake = self
            .http
            .get(manifest.url(catalog))
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        let snapshot = self.build(&manifest, lake).await?;
        self.snapshot.store(Some(Arc::new(snapshot)));
        Ok(true)
    }

    async fn build(
        &self,
        manifest: &Manifest,
        lake: bytes::Bytes,
    ) -> Result<Snapshot, CatalogError> {
        let tables: BTreeMap<String, TableMeta> = manifest
            .tables
            .iter()
            .filter(|(name, t)| {
                t.status == TableStatus::Ready && is_ident(name) && !t.published_files().is_empty()
            })
            .map(|(name, t)| {
                let files = t.published_files();
                let export = match t.policy {
                    PolicyKind::Incremental => {
                        "incremental export (hourly deltas plus per-partition base files; \
                        a row can appear twice with different `created_at`, the newest wins)"
                    }
                    PolicyKind::Snapshot => "full snapshot, refreshed every 1 to 6 hours",
                };
                let table = TableMeta {
                    comment: format!(
                        "ClickHouse table default.{name}, {export}; {} {DATA_EXTENSION} file(s), manifest v{}",
                        files.len(),
                        manifest.version
                    ),
                    column_types: t
                        .columns
                        .iter()
                        .map(|c| {
                            let mut text = format!("ClickHouse type: {}", c.ch_type);
                            if let Some(comment) = &c.comment {
                                text.push_str(". ");
                                text.push_str(comment);
                            }
                            (c.name.clone(), text)
                        })
                        .collect(),
                };
                (name.clone(), table)
            })
            .collect();
        if tables.is_empty() {
            return Err(CatalogError::Empty);
        }
        info!(
            "Rebuilding MCP snapshot catalog from manifest v{}: {} tables",
            manifest.version,
            tables.len()
        );

        let dir = self.work_dir.join(uuid::Uuid::new_v4().to_string());
        let db = Database {
            path: dir.join(format!("{DATABASE}.duckdb")),
            lake_path: dir
                .join("lake")
                .join(format!("catalog.{CATALOG_EXTENSION}")),
            work_dir: self.work_dir.clone(),
            data_url: format!("{}/", manifest.public_url.trim_end_matches('/')),
        };
        let (conn, tables) = tokio::task::spawn_blocking({
            let dir = dir.clone();
            move || -> Result<_, CatalogError> {
                std::fs::create_dir_all(dir.join("lake"))?;
                std::fs::write(&db.lake_path, &lake)?;
                let tables = build_database(&db, &tables)?;
                let conn = db.open(AccessMode::ReadOnly)?;
                Ok((conn, tables))
            }
        })
        .await??;
        Ok(Snapshot {
            conn: Mutex::new(conn),
            dir,
            tables,
            version: manifest.version,
        })
    }
}

/// Reads what queries over `snapshot`'s tables need from every file into the cache shared
/// by all of the process's databases (see [`warm_up_sql`]).
fn warm_up(snapshot: &Snapshot) -> Result<(), QueryError> {
    let conn = snapshot
        .conn
        .lock()
        .map_err(|e| QueryError::Internal(e.to_string()))?
        .try_clone()?;
    for (name, table) in &snapshot.tables {
        conn.execute_batch(&warm_up_sql(name, table))?;
    }
    Ok(())
}

/// Binding a table's view (`EXPLAIN`) reads the footer of every file; a filter no base
/// partition passes (`match_id < 1`) then reads the zone maps of the delta and residual files,
/// which every filtered query scans.
fn warm_up_sql(name: &str, table: &TableInfo) -> String {
    let explain = format!("EXPLAIN SELECT count(*) FROM {name};");
    if table.columns.iter().any(|c| c.name == "match_id") {
        format!("{explain} SELECT count(*) FROM {name} WHERE match_id < 1;")
    } else {
        explain
    }
}

/// What the view of one published table is annotated with.
#[derive(Clone)]
struct TableMeta {
    comment: String,
    column_types: HashMap<String, String>,
}

struct Database {
    path: PathBuf,
    /// The downloaded catalog, attached as `lake` on every open.
    lake_path: PathBuf,
    work_dir: PathBuf,
    data_url: String,
}

impl Database {
    fn dir(&self, name: &str) -> String {
        self.work_dir.join(name).to_string_lossy().into_owned()
    }

    /// Opens the database with the resource limits and the lake's catalog attached as
    /// `lake`. Read-only opens are additionally locked down: the only file system access
    /// left is the lake's URL prefix, the catalog plus `DuckDB`'s own temp and secret
    /// directories, and no setting can be changed afterwards.
    fn open(&self, access_mode: AccessMode) -> Result<Connection, CatalogError> {
        let read_only = matches!(access_mode, AccessMode::ReadOnly);
        let config = Config::default()
            .access_mode(access_mode)?
            .max_memory(MEMORY_LIMIT)?
            .threads(THREADS)?
            .with("extension_directory", self.dir("extensions"))?
            .with("temp_directory", self.dir("tmp"))?
            .with("secret_directory", self.dir("secrets"))?
            .with("max_temp_directory_size", MAX_TEMP_DIRECTORY_SIZE)?;
        let conn = Connection::open_with_flags(&self.path, config)?;
        // `read_vortex` comes from the vortex extension; the catalog is a plain database.
        if !read_only {
            conn.execute_batch("INSTALL httpfs; INSTALL icu; INSTALL vortex;")?;
        }
        // Unlike the extension settings, the HTTP ones are per connection: without GLOBAL they
        // would miss the `try_clone()`d connections that queries run on.
        conn.execute_batch(
            "LOAD httpfs;
             LOAD icu;
             LOAD vortex;
             SET autoinstall_known_extensions = false;
             SET autoload_known_extensions = false;
             SET GLOBAL http_retries = 5;
             SET GLOBAL http_retry_wait_ms = 500;
             SET GLOBAL http_retry_backoff = 2;",
        )?;
        conn.execute_batch(&format!(
            "ATTACH {} AS lake (READ_ONLY);",
            sql_str(&self.lake_path.to_string_lossy())
        ))?;
        if read_only {
            let lake_dir = self
                .lake_path
                .parent()
                .map_or_default(|p| format!("{}/", p.to_string_lossy()));
            // httpfs reads the system CA bundle on the first HTTPS request, through the
            // restricted file system.
            let ca_bundles = CA_BUNDLES
                .iter()
                .filter(|p| Path::new(p).is_file())
                .map(|p| sql_str(p))
                .collect::<Vec<_>>()
                .join(", ");
            conn.execute_batch(&format!(
                "SET allowed_directories = [{}, {}, {}, {}];
                 SET allowed_paths = [{ca_bundles}];
                 SET enable_external_access = false;
                 SET lock_configuration = true;",
                sql_str(&format!("{}/", self.dir("tmp"))),
                sql_str(&format!("{}/", self.dir("secrets"))),
                sql_str(&lake_dir),
                sql_str(&self.data_url),
            ))?;
        }
        Ok(conn)
    }
}

fn sql_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn sql_ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// Writes a database of views over the tables and views of the attached catalog,
/// annotated with the manifest's table and column comments, and returns the catalog metadata
/// `list_tables`/`list_columns` serve.
fn build_database(
    db: &Database,
    manifest_tables: &BTreeMap<String, TableMeta>,
) -> Result<BTreeMap<String, TableInfo>, CatalogError> {
    let conn = db.open(AccessMode::ReadWrite)?;
    let lake: Vec<String> = conn
        .prepare(
            "SELECT table_name FROM duckdb_tables() WHERE database_name = 'lake'
             UNION ALL
             SELECT view_name FROM duckdb_views() WHERE database_name = 'lake' AND NOT internal
             ORDER BY 1",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut expected = Vec::new();
    for name in lake.iter().filter(|n| is_ident(n)) {
        let Some(meta) = table_meta(manifest_tables, name) else {
            continue;
        };
        let view = sql_ident(name);
        conn.execute_batch(&format!("CREATE VIEW {view} AS SELECT * FROM lake.{view}"))?;
        conn.execute_batch(&format!(
            "COMMENT ON VIEW {view} IS {}",
            sql_str(&meta.comment)
        ))?;
        let mut describe = conn.prepare(&format!("DESCRIBE {view}"))?;
        let view_columns: Vec<String> = describe
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for (column, ch_type) in &meta.column_types {
            if view_columns.contains(column) {
                conn.execute_batch(&format!(
                    "COMMENT ON COLUMN {view}.{} IS {}",
                    sql_ident(column),
                    sql_str(ch_type)
                ))?;
            }
        }
        expected.push(name.clone());
    }

    let mut tables: BTreeMap<String, TableInfo> = conn
        .prepare(&format!(
            "SELECT view_name, comment FROM duckdb_views() WHERE database_name = {}",
            sql_str(DATABASE)
        ))?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                TableInfo {
                    comment: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    columns: Vec::new(),
                },
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut columns = conn.prepare(&format!(
        "SELECT table_name, column_name, data_type, is_nullable, comment
         FROM duckdb_columns() WHERE database_name = {} ORDER BY table_name, column_index",
        sql_str(DATABASE)
    ))?;
    for row in columns.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            ColumnInfo {
                name: row.get(1)?,
                data_type: row.get(2)?,
                nullable: row.get(3)?,
                comment: row.get(4)?,
            },
        ))
    })? {
        let (table, column) = row?;
        if let Some(info) = tables.get_mut(&table) {
            info.columns.push(column);
        }
    }
    let built: Vec<String> = tables.keys().cloned().collect();
    if expected.is_empty() || built != expected || tables.values().any(|t| t.columns.is_empty()) {
        return Err(CatalogError::Mismatch { built, expected });
    }
    drop(columns);
    conn.close().map_err(|(_, e)| e)?;
    Ok(tables)
}

/// Annotations for a relation of the catalog: a published table, or the `<table>_latest`
/// view the catalog adds over an incremental table. `None` for anything else.
fn table_meta(manifest_tables: &BTreeMap<String, TableMeta>, name: &str) -> Option<TableMeta> {
    if let Some(meta) = manifest_tables.get(name) {
        return Some(meta.clone());
    }
    let base = name.strip_suffix("_latest")?;
    let meta = manifest_tables.get(base)?;
    Some(TableMeta {
        comment: format!(
            "`{base}` with duplicates resolved: only the newest `created_at` row per \
             (`match_id`, `account_id`) is kept. Filters on `match_id`, `account_id` and \
             `start_time` are pushed below the deduplication, but it is much slower than `{base}` \
             over long windows (a 90-day `min(start_time)` per hero times out); use it only when \
             exact counts matter."
        ),
        column_types: meta.column_types.clone(),
    })
}

/// `sql` as one read-only statement, the way `DuckDB`'s parser writes it back: without comments
/// or a trailing `;`. `None` if it does not parse, so preparing it reports the syntax error.
///
/// Only SELECT statements (which DESCRIBE, SHOW and SUMMARIZE are) serialize; everything else
/// fails with "not implemented". The read-only database already rejects writes; this keeps a
/// query from detaching the catalog for everyone else.
fn read_only_statement(conn: &Connection, sql: &str) -> Result<Option<String>, QueryError> {
    let (error_type, statements, canonical): (Option<String>, Option<u64>, Option<String>) = conn
        .query_row(
            "SELECT json_extract_string(j, '$.error_type'),
                    json_array_length(j, '$.statements'),
                    CASE WHEN json_array_length(j, '$.statements') = 1 THEN json_deserialize_sql(j) END
             FROM (SELECT json_serialize_sql(?::VARCHAR) AS j)",
            [sql],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
    // A statement that is not a SELECT fails with "not implemented", SQL that does not parse
    // has no statements, and the canonical form is only written back for exactly one.
    match (error_type.as_deref(), statements) {
        (Some("not implemented"), _) => Err(QueryError::NotReadOnly),
        // Every statement but the last would run in full and its result be thrown away.
        (_, Some(2..)) => Err(QueryError::MultipleStatements),
        _ => Ok(canonical),
    }
}

/// Prepares `canonical`, the agent's `sql` as `DuckDB` writes it back, under the `max_rows` cap:
/// `query_arrow` materializes the whole result before the first batch, so the cap goes into the
/// query and `DuckDB` stops reading once it has one row too many. If the capped query does not
/// prepare, `sql` is prepared instead: its error is the one to report, since it quotes the agent's
/// text, and if it prepares, `DuckDB` wrote back SQL it cannot run, so `sql` runs uncapped.
fn prepare_capped<'conn>(
    conn: &'conn Connection,
    sql: &str,
    canonical: &str,
    max_rows: usize,
    cancelled: &AtomicBool,
) -> Result<duckdb::Statement<'conn>, QueryError> {
    let capped = format!(
        "SELECT * FROM ({canonical}) LIMIT {}",
        max_rows.saturating_add(1)
    );
    // `prepare` runs every statement but the last, so the sandbox must not depend on `DuckDB`
    // writing `canonical` back as exactly one statement.
    read_only_statement(conn, &capped)?;
    conn.prepare(&capped).or_else(|capped_error| {
        // An interrupted prepare is no reason to run the query without the cap.
        check_cancelled(cancelled)?;
        let stmt = conn.prepare(sql)?;
        warn!("SQL query runs without the row cap, its canonical form failed: {capped_error}");
        Ok(stmt)
    })
}

#[cfg(test)]
pub(crate) fn run_query(conn: &Connection, sql: &str) -> Result<QueryOutput, QueryError> {
    run_cancellable_query(conn, sql, MAX_ROWS, &AtomicBool::new(false))
}

/// Runs `sql` for at most `max_rows` rows and about `MAX_RESULT_BYTES`, stopping before each
/// statement once `cancelled` is set.
fn run_cancellable_query(
    conn: &Connection,
    sql: &str,
    max_rows: usize,
    cancelled: &AtomicBool,
) -> Result<QueryOutput, QueryError> {
    check_cancelled(cancelled)?;
    let canonical = read_only_statement(conn, sql)?;
    check_cancelled(cancelled)?;
    let mut stmt = match canonical {
        Some(canonical) => prepare_capped(conn, sql, &canonical, max_rows, cancelled)?,
        None => conn.prepare(sql)?,
    };
    check_cancelled(cancelled)?;
    let mut batches = Vec::new();
    let mut remaining = max_rows;
    let mut remaining_bytes = MAX_RESULT_BYTES;
    let mut truncated = false;
    for batch in stmt.query_arrow([])? {
        let bytes = batch.get_array_memory_size();
        if bytes > remaining_bytes {
            // Keeps the share of rows that fits, assuming they are about the same size, copied
            // out so the rest of the batch is freed: a slice holds on to all of its buffers.
            let fit = batch
                .num_rows()
                .saturating_mul(remaining_bytes)
                .checked_div(bytes)
                .unwrap_or(0)
                .min(remaining);
            let rows = UInt32Array::from_iter_values(0..u32::try_from(fit).unwrap_or(u32::MAX));
            let kept = take_record_batch(&batch, &rows)
                .map_err(|e| QueryError::Internal(e.to_string()))?;
            batches.push(kept);
            truncated = true;
            break;
        }
        if batch.num_rows() > remaining {
            batches.push(batch.slice(0, remaining));
            truncated = true;
            break;
        }
        remaining = remaining.saturating_sub(batch.num_rows());
        remaining_bytes = remaining_bytes.saturating_sub(bytes);
        batches.push(batch);
    }
    Ok(QueryOutput {
        schema: stmt.schema(),
        batches,
        truncated,
    })
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), QueryError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(QueryError::Cancelled);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use core::assert_matches;
    use duckdb::arrow::array::AsArray as _;
    use duckdb::arrow::datatypes::Int64Type;

    use super::*;

    #[test]
    fn warm_up_scans_the_increments_only_of_tables_with_match_id() {
        let column = |name: &str| ColumnInfo {
            name: name.to_owned(),
            data_type: "BIGINT".to_owned(),
            nullable: false,
            comment: None,
        };
        let table = |columns: Vec<ColumnInfo>| TableInfo {
            comment: String::new(),
            columns,
        };
        assert_eq!(
            warm_up_sql(
                "match_player",
                &table(vec![column("match_id"), column("start_time")])
            ),
            "EXPLAIN SELECT count(*) FROM match_player; \
             SELECT count(*) FROM match_player WHERE match_id < 1;"
        );
        assert_eq!(
            warm_up_sql("steam_profiles", &table(vec![column("account_id")])),
            "EXPLAIN SELECT count(*) FROM steam_profiles;"
        );
    }

    /// A database whose plain `DuckDB` catalog holds table `t` and view `t_latest`, the way the
    /// data dump publishes them (with a table in place of the `read_vortex` view, so building it
    /// needs no Vortex file).
    fn test_database() -> (Database, PathBuf) {
        let work_dir =
            std::env::temp_dir().join(format!("deadlock-mcp-test-{}", uuid::Uuid::new_v4()));
        let data_dir = work_dir.join("data");
        std::fs::create_dir_all(work_dir.join("lake")).unwrap();
        let db = Database {
            path: work_dir.join("deadlock.duckdb"),
            lake_path: work_dir.join("lake").join("catalog.duckdb"),
            work_dir: work_dir.clone(),
            data_url: format!("{}/", data_dir.to_string_lossy()),
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "ATTACH {} AS lake;
             CREATE TABLE lake.t AS SELECT 1 AS match_id, 2 AS account_id;
             CREATE VIEW lake.t_latest AS SELECT * FROM lake.t;
             DETACH lake;",
            sql_str(&db.lake_path.to_string_lossy()),
        ))
        .unwrap();
        (db, work_dir)
    }

    /// A catalog serving an in-memory database, with `slots` query slots.
    fn memory_catalog(slots: usize) -> SnapshotCatalog {
        let dir = std::env::temp_dir().join(format!("deadlock-mcp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        SnapshotCatalog {
            http: reqwest::Client::new(),
            manifest_url: String::new(),
            work_dir: dir.clone(),
            snapshot: ArcSwapOption::from_pointee(Snapshot {
                conn: Mutex::new(Connection::open_in_memory().unwrap()),
                dir,
                tables: BTreeMap::new(),
                version: 0,
            }),
            query_permits: Arc::new(Semaphore::new(slots)),
        }
    }

    /// Runs for minutes unless interrupted.
    const ENDLESS_QUERY: &str =
        "SELECT count(*) FROM range(10000000000) t(i) WHERE md5(i::VARCHAR) LIKE 'ffff%'";

    /// Runs a query that would take minutes with `cancel`, and asserts that it is cancelled and
    /// gives its slot back within seconds.
    fn assert_cancelled(cancel: CancellationToken) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (result, released) = runtime.block_on(async {
            let catalog = memory_catalog(1);
            let result = catalog
                .query(ENDLESS_QUERY.to_owned(), MAX_ROWS, cancel)
                .await;
            let slot = catalog.query_permits.acquire();
            let released = tokio::time::timeout(Duration::from_secs(10), slot).await;
            (result, released.is_ok())
        });
        // Waits for the query to drop the snapshot and its directory, but not forever for a
        // query that was never interrupted.
        runtime.shutdown_timeout(Duration::from_secs(10));
        assert_matches!(result, Err(QueryError::Cancelled));
        assert!(released, "the cancelled query kept its slot");
    }

    #[test]
    fn cancelling_interrupts_a_running_query() {
        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            canceller.cancel();
        });
        assert_cancelled(cancel);
    }

    #[test]
    fn a_cancelled_query_runs_no_further_statement() {
        let conn = Connection::open_in_memory().unwrap();
        let result = run_cancellable_query(&conn, ENDLESS_QUERY, MAX_ROWS, &AtomicBool::new(true));
        assert_matches!(result, Err(QueryError::Cancelled));
    }

    #[tokio::test]
    async fn cancelling_stops_waiting_for_a_slot() {
        let catalog = memory_catalog(0);
        let cancel = CancellationToken::new();
        cancel.cancel();
        // Without the cancellation the query would be turned away as busy after waiting.
        let result = catalog.query("SELECT 1".to_owned(), MAX_ROWS, cancel).await;
        assert_matches!(result, Err(QueryError::Cancelled));
    }

    #[test]
    fn views_cover_the_catalog_tables_and_latest_views() {
        let (db, work_dir) = test_database();
        let meta = TableMeta {
            comment: "table t".to_owned(),
            column_types: HashMap::from([(
                "match_id".to_owned(),
                "ClickHouse type: UInt64".to_owned(),
            )]),
        };
        let tables = build_database(&db, &BTreeMap::from([("t".to_owned(), meta)])).unwrap();
        assert_eq!(tables.keys().collect::<Vec<_>>(), ["t", "t_latest"]);
        assert_eq!(tables["t"].comment, "table t");
        assert!(tables["t_latest"].comment.contains("newest"));
        assert_eq!(
            tables["t_latest"].columns[0].comment.as_deref(),
            Some("ClickHouse type: UInt64")
        );

        let ro = db.open(AccessMode::ReadOnly).unwrap();
        let out = run_query(&ro, "SELECT * FROM t_latest").unwrap();
        assert_eq!(out.batches[0].num_rows(), 1);
        drop(ro);
        std::fs::remove_dir_all(&work_dir).unwrap();
    }

    /// Installs the vortex extension: `cargo test -p deadlock-api vortex_catalog -- --ignored`.
    #[test]
    #[ignore = "downloads the vortex extension"]
    fn vortex_catalog_serves_views_under_the_lockdown() {
        let work_dir =
            std::env::temp_dir().join(format!("deadlock-mcp-test-{}", uuid::Uuid::new_v4()));
        let data_dir = work_dir.join("data");
        std::fs::create_dir_all(work_dir.join("lake")).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let db = Database {
            path: work_dir.join("deadlock.duckdb"),
            lake_path: work_dir.join("lake").join("catalog.duckdb"),
            work_dir: work_dir.clone(),
            data_url: format!("{}/", data_dir.to_string_lossy()),
        };
        let file = sql_str(&format!("{}a.vortex", db.data_url));
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!(
            "INSTALL vortex; LOAD vortex;
             COPY (SELECT 1::UBIGINT AS match_id, 2::UINTEGER AS account_id) TO {file} (FORMAT vortex);
             ATTACH {} AS lake;
             CREATE VIEW lake.t AS SELECT * FROM read_vortex([{file}]);
             CREATE VIEW lake.t_latest AS SELECT * FROM lake.t;
             CREATE TABLE lake.files AS SELECT {file} AS url;
             DETACH lake;",
            sql_str(&db.lake_path.to_string_lossy()),
        ))
        .unwrap();
        drop(conn);
        let meta = TableMeta {
            comment: "table t".to_owned(),
            column_types: HashMap::new(),
        };
        let tables = build_database(&db, &BTreeMap::from([("t".to_owned(), meta)])).unwrap();
        assert_eq!(tables.keys().collect::<Vec<_>>(), ["t", "t_latest"]);

        let ro = db.open(AccessMode::ReadOnly).unwrap();
        let out = run_query(&ro, "SELECT * FROM t_latest").unwrap();
        assert_eq!(out.batches[0].num_rows(), 1);
        run_query(&ro, "SELECT * FROM read_vortex('/etc/passwd')").unwrap_err();
        drop(ro);
        std::fs::remove_dir_all(&work_dir).unwrap();
    }

    #[test]
    fn query_connections_inherit_the_settings() {
        let (db, work_dir) = test_database();
        db.open(AccessMode::ReadWrite).unwrap().close().unwrap();
        let ro = db.open(AccessMode::ReadOnly).unwrap();
        // Queries run on clones, as in `SnapshotCatalog::query`.
        let conn = ro.try_clone().unwrap();
        for (name, value) in [
            ("http_retries", "5"),
            ("http_retry_wait_ms", "500"),
            ("http_retry_backoff", "2.0"),
        ] {
            let actual: String = conn
                .query_row(
                    &format!("SELECT current_setting('{name}')::VARCHAR"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(actual, value, "{name}");
        }
        drop((conn, ro));
        std::fs::remove_dir_all(&work_dir).unwrap();
    }

    #[test]
    fn read_only_database_rejects_writes_and_settings() {
        let (db, work_dir) = test_database();
        let rw = db.open(AccessMode::ReadWrite).unwrap();
        rw.execute_batch("CREATE VIEW v AS SELECT * FROM lake.t")
            .unwrap();
        rw.close().unwrap();

        let ro = db.open(AccessMode::ReadOnly).unwrap();
        assert_eq!(
            run_query(&ro, "SELECT * FROM v").unwrap().batches[0].num_rows(),
            1
        );
        for sql in [
            "CREATE TABLE foo (a INT)",
            "CREATE VIEW w AS SELECT 2",
            "INSERT INTO lake.t VALUES (3, 4)",
            "SET memory_limit = '100GB'",
            "SET enable_external_access = true",
            "INSTALL json",
            "DETACH lake",
            "/* x */ DETACH lake",
            "SELECT 1; DETACH lake",
            "USE lake",
            "PRAGMA version",
            "SELECT * FROM read_csv('/etc/passwd')",
            "SELECT * FROM read_text('/proc/self/environ')",
            "SELECT * FROM read_csv('https://s3-cache.deadlock-api.com/other-bucket/x.csv')",
            "SELECT * FROM glob('/etc/*')",
            "SELECT * FROM read_parquet('/tmp/*.parquet')",
            "ATTACH ':memory:' AS m",
            "ATTACH '/tmp/evil.duckdb' AS m",
            "COPY (SELECT 1) TO '/tmp/out.csv'",
            "COPY lake.t TO '/tmp/out.parquet'",
            "EXPORT DATABASE '/tmp/export'",
            "LOAD httpfs",
            "CHECKPOINT",
            "CREATE SECRET s (TYPE s3, KEY_ID 'a', SECRET 'b')",
            "RESET enable_external_access",
        ] {
            assert!(run_query(&ro, sql).is_err(), "{sql} should be rejected");
        }
        for sql in [
            "DESCRIBE v",
            "SHOW TABLES",
            "SUMMARIZE v",
            "FROM v",
            "SELECT FROM WHERE",
        ] {
            assert!(
                !matches!(run_query(&ro, sql), Err(QueryError::NotReadOnly)),
                "{sql} should pass the read-only check"
            );
        }
        assert_eq!(
            run_query(&ro, "SELECT count(*) FROM lake.t")
                .unwrap()
                .batches[0]
                .num_rows(),
            1,
            "the catalog must still be attached"
        );
        drop(ro);
        std::fs::remove_dir_all(&work_dir).unwrap();
    }

    #[test]
    fn row_cap_stops_reading() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("SET threads = 1").unwrap();
        // Any row past the first vectors fails the query: it must never be read.
        let out = run_query(
            &conn,
            "SELECT CASE WHEN i < 100000 THEN i ELSE error('read past the row cap') END AS i
             FROM range(10000000) t(i)",
        )
        .unwrap();
        assert!(out.truncated);
        assert_eq!(
            out.batches.iter().map(RecordBatch::num_rows).sum::<usize>(),
            MAX_ROWS
        );
    }

    #[test]
    fn byte_cap_truncates_large_values() {
        let conn = Connection::open_in_memory().unwrap();
        let out = run_cancellable_query(
            &conn,
            "SELECT repeat('x', 1000000) AS s FROM range(200)",
            100_000,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(out.truncated);
        let rows: usize = out.batches.iter().map(RecordBatch::num_rows).sum();
        assert!(
            rows > 0 && rows <= MAX_RESULT_BYTES / 1_000_000,
            "{rows} rows kept"
        );
        let bytes: usize = out
            .batches
            .iter()
            .map(RecordBatch::get_array_memory_size)
            .sum();
        assert!(bytes <= MAX_RESULT_BYTES + (1 << 20), "{bytes} bytes held");
    }

    #[test]
    fn capped_queries_keep_their_shape() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t AS SELECT range AS i FROM range(3)")
            .unwrap();
        for (sql, rows) in [
            ("SELECT i FROM t ORDER BY i DESC;", 3),
            ("SELECT i FROM t; ;\n", 3),
            ("SELECT i FROM t -- trailing comment", 3),
            ("SELECT i FROM t /* trailing */", 3),
            ("-- leading\nSELECT i FROM t;\n-- trailing", 3),
            ("SELECT ';' AS i FROM t; /* trailing */", 3),
            ("WITH x AS (SELECT 1 AS a) SELECT * FROM x", 1),
            ("FROM t LIMIT 2", 2),
            ("DESCRIBE t", 1),
            ("SHOW TABLES", 1),
            ("SUMMARIZE t", 1),
            ("VALUES (1), (2)", 2),
        ] {
            let out = run_query(&conn, sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
            assert_eq!(
                out.batches.iter().map(RecordBatch::num_rows).sum::<usize>(),
                rows,
                "{sql}"
            );
        }
        let out = run_query(&conn, "SELECT i FROM t ORDER BY i DESC").unwrap();
        let order = out.batches[0].column(0).as_primitive::<Int64Type>();
        assert_eq!(order.values(), &[2, 1, 0]);
    }

    #[test]
    fn multiple_statements_are_rejected() {
        let conn = Connection::open_in_memory().unwrap();
        assert_matches!(
            run_query(&conn, "SELECT 1; SELECT 2"),
            Err(QueryError::MultipleStatements)
        );
    }

    #[test]
    fn a_capped_query_cannot_break_out_of_its_subquery() {
        let conn = Connection::open_in_memory().unwrap();
        let canonical = "SELECT 1) t; CREATE TABLE escaped AS SELECT 1; SELECT * FROM (SELECT 1";
        prepare_capped(
            &conn,
            "SELECT 1",
            canonical,
            MAX_ROWS,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        let tables: i64 = conn
            .query_row("SELECT count(*) FROM duckdb_tables()", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tables, 0, "a statement outside the subquery ran");
    }

    #[test]
    fn errors_quote_the_original_query() {
        let conn = Connection::open_in_memory().unwrap();
        let Err(QueryError::DuckDb(e)) = run_query(&conn, "SELEC 1") else {
            panic!("expected a syntax error");
        };
        let message = e.to_string();
        assert!(message.contains(r#"near "SELEC""#), "{message}");
        assert!(message.contains("LINE 1: SELEC 1"), "{message}");

        let Err(QueryError::DuckDb(e)) = run_query(&conn, "SELECT nope -- typo\nFROM range(3)")
        else {
            panic!("expected a binder error");
        };
        let message = e.to_string();
        assert!(message.contains("LINE 1: SELECT nope -- typo"), "{message}");
    }
}
