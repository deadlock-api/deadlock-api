//! Hourly incremental dump of the public tables to the R2 data lake.
//!
//! One replica (redis lease) runs a tick every hour: hourly delta files for incremental
//! tables, fresh snapshots for the small ones, a bounded amount of partition rebuilds
//! (compaction), a catalog, and finally a conditional write of `manifest.json`, the only state
//! readers see.
//!
//! The data files are Vortex, the catalog a plain read-only `DuckDB` database of views over
//! `read_vortex` (under the `v2` prefix). Any failure leaves the manifest untouched; the next
//! tick resumes from the working manifest checkpointed after every export (`checkpoint`), or from
//! the published one. Objects a published manifest dropped are swept at the start of the
//! next tick, so they outlive it by less than an hour.
//!
//! Privacy deletions need no work here: the row policies hide protected accounts from every
//! export, and the rolling refresh rebuilds each partition within `max_base_age_secs`.

use core::time::Duration;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use db_clients::Lease;
use object_store::path::Path;
use object_store::{Attribute, Attributes, ObjectStore, PutOptions, PutPayload};
use redis::aio::ConnectionManager;
use sqlx::{Pool, Postgres};
use tracing::{error, info, warn};

use self::compaction::Params;
use self::export::{Exporter, Increment};
use self::manifest::{
    CATALOG_EXTENSION, Column, DATA_EXTENSION, FileEntry, FileKind, Manifest, PolicyKind, Sample,
    TableState, TableStatus, column_count,
};
use self::policy::{Policy, TABLES, TablePolicy};
use crate::SHUTDOWN_TOKEN;
use crate::context::DataDumpConfig;
use crate::services::feature_flags::{DATA_DUMP, FeatureFlags};
use crate::services::protected_accounts::update_row_policy;

mod asset_views;
mod catalog;
mod checkpoint;
mod compaction;
mod export;
pub(crate) mod manifest;
mod policy;
mod sql;
mod sweep;

const TICK: Duration = Duration::from_secs(3600);
const HOUR: i64 = 3600;
const FOLD_EVERY: chrono::Duration = chrono::Duration::hours(20);
/// Base files per tick whose missing `match_id` / `start_time` bounds are read.
const BOUNDS_BACKFILL_PER_TICK: usize = 500;
/// Rows in a table's sample file, and how often it is rewritten.
const SAMPLE_ROWS: u64 = 100;
const SAMPLE_EVERY: chrono::Duration = chrono::Duration::hours(24);

#[derive(Debug, thiserror::Error)]
pub(crate) enum DumpError {
    #[error("ClickHouse: {0}")]
    ClickHouse(#[from] clickhouse::error::Error),
    #[error("object store: {0}")]
    ObjectStore(#[from] object_store::Error),
    #[error("redis: {0}")]
    Redis(#[from] redis::RedisError),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("duckdb: {0}")]
    DuckDb(#[from] duckdb::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("task: {0}")]
    Join(#[from] tokio::task::JoinError),
    #[error("row policy: {0}")]
    RowPolicy(#[from] crate::error::APIError),
    #[error("manifest changed since it was loaded; another replica published")]
    ManifestConflict,
    #[error("unsupported manifest format version {0}")]
    ManifestFormat(u32),
    #[error("shutting down")]
    Shutdown,
}

pub(crate) struct DataDump {
    pub(crate) config: DataDumpConfig,
    /// `dump_user`: reads the `dump.*` views and writes to R2 through the named collection.
    pub(crate) ch_dump: clickhouse::Client,
    /// Admin client for the GDPR row policies.
    pub(crate) ch_admin: clickhouse::Client,
    pub(crate) pg: Pool<Postgres>,
    pub(crate) redis: ConnectionManager,
    pub(crate) feature_flags: FeatureFlags,
    pub(crate) store: Arc<dyn ObjectStore>,
    pub(crate) work_dir: PathBuf,
}

fn ts(unix: i64) -> String {
    DateTime::from_timestamp(unix, 0).map_or_else(
        || unix.to_string(),
        |d| d.format("%Y%m%dT%H%M%SZ").to_string(),
    )
}

/// An uploaded catalog: its versioned key, the `DuckDB` version it was written with and its views.
struct PublishedCatalog {
    key: String,
    duckdb_version: String,
    views: BTreeMap<String, manifest::ViewState>,
}

/// One partition rebuild: what [`DataDump::export_base`] writes.
#[derive(Clone, Copy)]
struct BaseExport<'a> {
    name: &'a str,
    sink: &'a sql::Sink<'a>,
    /// Number of the table's columns (see `FileEntry::columns`).
    columns: u32,
    generation: u32,
    range: sql::BaseRange<'a>,
    watermark: &'a str,
    watermark_hi: i64,
    /// Read the written files' `match_id` / `start_time` bounds into their entries.
    bounds: bool,
}

/// One watermark window over every partition: what [`DataDump::export_residual`] and
/// [`DataDump::export_delta`] write.
#[derive(Clone, Copy)]
struct ResidualExport<'a> {
    name: &'a str,
    sink: &'a sql::Sink<'a>,
    /// Number of the table's columns (see `FileEntry::columns`).
    columns: u32,
    generation: u32,
    partition_expr: &'a str,
    watermark: &'a str,
    lo: i64,
    hi: i64,
    /// `residual` (fold), `repack`, `resplit` or `delta`: names the export steps.
    label: &'a str,
}

/// Takes the `dump` view's current `columns` into `state`, starting a new generation when
/// they changed incompatibly (or when the table has none yet). It replaces the old one file by
/// file, unless a column changed its type: a view cannot read both types, so that builds a
/// second copy first.
fn adopt_columns(name: &str, state: &mut TableState, columns: Vec<Column>) {
    if state.generation == 0 && state.building.is_none() {
        state.building = Some(1);
    }
    let old_shape: Vec<_> = state.columns.iter().map(Column::shape).collect();
    let new_shape: Vec<_> = columns.iter().map(Column::shape).collect();
    if new_shape != old_shape {
        let additive = old_shape.iter().all(|c| new_shape.contains(c));
        if additive {
            info!(
                "data dump: {name} gained columns; keeping generation {}",
                state.generation
            );
        } else if state.building.is_none() {
            let next = state.generation.saturating_add(1);
            let retyped = old_shape
                .iter()
                .any(|(name, ty)| new_shape.iter().any(|(n, t)| n == name && t != ty));
            if retyped {
                warn!(
                    "data dump: {name} columns changed type; building generation {next} next to the current one"
                );
                state.building = Some(next);
                state.side_by_side = true;
            } else {
                warn!(
                    "data dump: {name} schema changed incompatibly; replacing its files with generation {next}"
                );
                state.migrate_in_place(next, |_| true);
            }
        } else {
            warn!(
                "data dump: {name} schema changed again while generation {:?} is building",
                state.building
            );
        }
    }
    state.columns = columns;
}

/// The redis key of the lake's lease (`leader`) or checkpoint. The `:vortex` suffix is from
/// when a Parquet lake ran next to this one; renaming it would lose a running tick's
/// checkpoint.
fn redis_key(name: &str) -> String {
    format!("data_dump:{name}:vortex")
}

fn shutdown_check() -> Result<(), DumpError> {
    if SHUTDOWN_TOKEN.is_cancelled() {
        return Err(DumpError::Shutdown);
    }
    Ok(())
}

impl DataDump {
    /// Runs a tick every hour.
    pub(crate) fn spawn(self) {
        // Tracked, so a shutdown waits for the tick to give up its lease (see `tick`).
        crate::BACKGROUND_TASKS.spawn(async move {
            let mut tick = tokio::time::interval(TICK);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            while SHUTDOWN_TOKEN
                .run_until_cancelled(tick.tick())
                .await
                .is_some()
            {
                if !self.feature_flags.is_enabled(&DATA_DUMP) {
                    info!("data dump: disabled by its feature flag; skipping tick");
                    continue;
                }
                self.tick().await;
            }
        });
    }

    fn key(&self, rest: &str) -> String {
        format!("{}/{rest}", self.config.prefix.trim_matches('/'))
    }

    /// The export target of a table with `columns`.
    fn sink(&self, table: &str, columns: &[Column]) -> sql::Sink<'_> {
        sql::Sink::new(&self.config.named_collection, table, columns)
    }

    /// Key of a new data file: `tables/<rest>.<extension>` under the lake's prefix.
    fn data_key(&self, rest: &str) -> String {
        self.key(&format!("tables/{rest}.{DATA_EXTENSION}"))
    }

    async fn tick(&self) {
        let run_id: String = uuid::Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(12)
            .collect();
        let lease = match Lease::acquire(
            self.redis.clone(),
            &redis_key("leader"),
            &run_id,
            Duration::from_secs(self.config.lease_ttl_secs),
        )
        .await
        {
            Ok(Some(lease)) => lease,
            Ok(None) => {
                info!(
                    prefix = self.config.prefix,
                    "data dump: another replica holds the lease; skipping tick"
                );
                return;
            }
            Err(e) => {
                error!("data dump: lease acquisition failed: {e}");
                return;
            }
        };
        info!(
            run_id,
            prefix = self.config.prefix,
            "data dump tick started"
        );
        let started = std::time::Instant::now();
        // Exports run for hours, longer than the shutdown grace period. Dropping one mid-way
        // is safe: its queries keep running server-side and the next leader kills them first
        // (`kill_orphans`), nothing is published until the manifest write at the end, and the
        // next leader resumes from the last checkpoint.
        // Releasing the lease right away lets the replica replacing this one take over.
        let result = SHUTDOWN_TOKEN
            .run_until_cancelled(self.run(&run_id))
            .await
            .unwrap_or(Err(DumpError::Shutdown));
        match result {
            Ok(()) => info!(
                run_id,
                prefix = self.config.prefix,
                secs = started.elapsed().as_secs(),
                "data dump tick finished"
            ),
            Err(e) => error!(
                run_id,
                prefix = self.config.prefix,
                secs = started.elapsed().as_secs(),
                "data dump tick failed: {e}"
            ),
        }
        lease.release().await;
    }

    async fn run(&self, run_id: &str) -> Result<(), DumpError> {
        let exporter = Exporter {
            ch: self.ch_dump.clone(),
            store: Arc::clone(&self.store),
            named_collection: self.config.named_collection.clone(),
            run_id: run_id.to_owned(),
        };
        if !Self::can_write(&exporter).await? {
            return Ok(());
        }
        // Exports of a replaced container keep running server-side; nobody would record them.
        if let Err(e) = self.ch_dump.query(&sql::kill_orphans()).execute().await {
            warn!("data dump: could not kill orphaned queries: {e}");
        }

        let manifest_key = self.key("manifest.json");
        let checkpoint_key = redis_key("checkpoint");
        let manifest::LoadedManifest {
            mut manifest,
            e_tag,
        } = manifest::load(&self.store, &manifest_key, &self.config.public_url).await?;
        manifest.public_url = self.config.public_url.trim_end_matches('/').to_owned();
        // Readers re-read the manifest far more often than hourly (the MCP server every 5
        // minutes), so whatever the previous publish dropped can go before this tick uploads.
        if let Some(published_at) = manifest.generated_at
            && let Err(e) = self.sweep(&manifest, published_at).await
        {
            warn!("data dump: sweep failed: {e}");
        }

        // Resume an unfinished tick. Its uploads are newer than the published manifest, so the
        // sweep above left them alone.
        if let Some(working) = checkpoint::load(&self.redis, &checkpoint_key, &manifest).await {
            info!(
                version = manifest.version,
                "data dump: resuming the unfinished tick from its checkpoint"
            );
            manifest = working;
            manifest.public_url = self.config.public_url.trim_end_matches('/').to_owned();
        }

        // The policies filter protected accounts out of the INVOKER views for the dump user.
        update_row_policy(&self.pg, &self.ch_admin).await?;

        let now_hi = exporter
            .fetch_i64(&sql::now_hi(self.config.lag_secs), "now")
            .await?;
        let fold_due = manifest
            .last_fold_at
            .is_none_or(|t| Utc::now().signed_duration_since(t) > FOLD_EVERY);

        let mut first_error: Option<DumpError> = None;
        for table in TABLES {
            shutdown_check()?;
            let result = match table.policy {
                Policy::Snapshot { .. } => {
                    self.export_snapshot(&exporter, &mut manifest, table, now_hi)
                        .await
                }
                Policy::Incremental { .. } => {
                    self.export_incremental(&exporter, &mut manifest, table, now_hi, fold_due)
                        .await
                }
            };
            if let Err(e) = result {
                error!("data dump: table {} failed: {e}", table.name);
                if matches!(e, DumpError::Shutdown) {
                    return Err(e);
                }
                first_error.get_or_insert(e);
            }
            self.refresh_sample(&exporter, &mut manifest, table.name)
                .await;
            checkpoint::save(&self.redis, &checkpoint_key, &manifest).await;
        }
        if fold_due {
            manifest.last_fold_at = Some(Utc::now());
        }

        let next_version = manifest.version.saturating_add(1);
        if let Err(e) = self
            .update_catalog(&mut manifest, next_version, run_id)
            .await
        {
            error!("data dump: catalog build failed, keeping the previous catalog: {e}");
            first_error.get_or_insert(e);
        }

        manifest.version = next_version;
        manifest.generated_at = Some(Utc::now());
        manifest::publish(&self.store, &manifest_key, &manifest, e_tag.as_deref()).await?;
        checkpoint::clear(&self.redis, &checkpoint_key).await;
        info!(
            version = manifest.version,
            url = manifest.url(&manifest_key),
            tables = ?manifest
                .tables
                .iter()
                .map(|(n, t)| format!("{n}:{:?}:{}files", t.status, t.published_files().len()))
                .collect::<Vec<_>>(),
            "data dump manifest published"
        );
        first_error.map_or(Ok(()), Err)
    }

    /// Builds the catalog of `manifest` (if any table is ready) and records it there.
    async fn update_catalog(
        &self,
        manifest: &mut Manifest,
        version: u64,
        run_id: &str,
    ) -> Result<(), DumpError> {
        if !manifest
            .tables
            .values()
            .any(|t| t.status == TableStatus::Ready)
        {
            return Ok(());
        }
        let published = self.build_catalog(manifest, version, run_id).await?;
        manifest.catalog = Some(published.key);
        manifest.duckdb_version = Some(published.duckdb_version);
        manifest.views = published.views;
        Ok(())
    }

    /// Whether `ClickHouse` can write the lake's files: they need the Vortex writer settings of
    /// `ClickHouse` 26.12.
    async fn can_write(exporter: &Exporter) -> Result<bool, DumpError> {
        let supported = exporter
            .fetch_i64(sql::supports_vortex_writer(), "vortex-support")
            .await?
            > 0;
        if !supported {
            warn!(
                "data dump: ClickHouse lacks the Vortex writer settings (needs 26.12+); \
                 skipping the tick"
            );
        }
        Ok(supported)
    }

    /// Deletes data files and catalogs `manifest`, published at `published_at`, no longer
    /// references.
    async fn sweep(
        &self,
        manifest: &Manifest,
        published_at: DateTime<Utc>,
    ) -> Result<(), DumpError> {
        let referenced: HashSet<String> = manifest.referenced_keys().map(str::to_owned).collect();
        sweep::sweep(&self.store, &self.key("tables/"), &referenced, published_at).await?;
        let catalogs: HashSet<String> = manifest.catalog.iter().cloned().collect();
        sweep::sweep(&self.store, &self.key("catalog/"), &catalogs, published_at).await?;
        Ok(())
    }

    async fn fetch_columns(
        &self,
        exporter: &Exporter,
        table: &str,
    ) -> Result<Vec<Column>, DumpError> {
        #[derive(clickhouse::Row, serde::Deserialize)]
        struct ColumnRow {
            name: String,
            #[serde(rename = "type")]
            ch_type: String,
            comment: String,
        }
        Ok(exporter
            .ch
            .query(&sql::columns(table))
            .fetch_all::<ColumnRow>()
            .await?
            .into_iter()
            .map(|c| Column {
                name: c.name,
                ch_type: c.ch_type,
                comment: (!c.comment.is_empty()).then_some(c.comment),
            })
            .collect())
    }

    async fn export_snapshot(
        &self,
        exporter: &Exporter,
        manifest: &mut Manifest,
        table: &TablePolicy,
        now_hi: i64,
    ) -> Result<(), DumpError> {
        let Policy::Snapshot {
            every_hours,
            chunk_column,
        } = table.policy
        else {
            return Ok(());
        };
        // Ticks drift by minutes, so a refresh is due a little early rather than a tick late.
        let due_after = every_hours.saturating_mul(HOUR).saturating_sub(HOUR / 2);
        if let Some(state) = manifest.tables.get(table.name)
            && state.status == TableStatus::Ready
            && state
                .watermark_hi
                .is_some_and(|hi| now_hi.saturating_sub(hi) < due_after)
        {
            return Ok(());
        }
        let name = table.name;
        let columns = self.fetch_columns(exporter, name).await?;
        let estimate: u64 = manifest
            .tables
            .get(name)
            .map_or(0, |s| s.files.iter().map(|f| f.bytes).sum());
        let files = self
            .export_snapshot_files(exporter, name, &columns, chunk_column, estimate, now_hi)
            .await?;
        if files.is_empty() {
            warn!("data dump: {name} is empty; keeping the previous snapshot");
            return Ok(());
        }
        let state = manifest
            .tables
            .entry(name.to_owned())
            .or_insert_with(|| TableState::new(PolicyKind::Snapshot, Vec::new()));
        state.columns = columns;
        state.status = TableStatus::Ready;
        state.watermark_hi = Some(now_hi);
        state.files = files;
        Ok(())
    }

    /// Exports snapshot table `name` as files of at most `compaction::MAX_FILE_BYTES` when it has
    /// a `chunk_column` (split by the `estimate`, oversized files re-exported in pieces), else
    /// as one file.
    async fn export_snapshot_files(
        &self,
        exporter: &Exporter,
        name: &str,
        columns: &[Column],
        chunk_column: Option<&str>,
        estimate: u64,
        now_hi: i64,
    ) -> Result<Vec<FileEntry>, DumpError> {
        let step = format!("{name}-snapshot");
        let sink = self.sink(name, columns);
        let mut todo = match chunk_column {
            Some(column) => {
                self.split_snapshot(
                    exporter,
                    name,
                    column,
                    compaction::Chunk::default(),
                    compaction::chunk_count(estimate),
                    &step,
                )
                .await?
            }
            None => vec![compaction::Chunk::default()],
        };
        // Popped from the back: export in chunk-column order.
        todo.reverse();
        let mut files = Vec::new();
        let mut seq = 0u32;
        while let Some(chunk) = todo.pop() {
            shutdown_check()?;
            let key = self.data_key(&format!(
                "{name}/snapshot/{}-{}-{seq}",
                ts(now_hi),
                exporter.run_id
            ));
            let sql = sql::snapshot_export(&sink, name, &key, chunk_column.map(|c| (c, chunk)));
            let chunk_step = format!("{step}-{seq}");
            seq = seq.saturating_add(1);
            let Some(written) = exporter.export(&sql, &key, &chunk_step).await? else {
                continue;
            };
            if let Some(column) = chunk_column
                && written.bytes > compaction::MAX_FILE_BYTES
            {
                let parts = compaction::chunk_count(written.bytes).max(2);
                let pieces = self
                    .split_snapshot(exporter, name, column, chunk, parts, &chunk_step)
                    .await?;
                if pieces.len() > 1 {
                    warn!(
                        key,
                        bytes = written.bytes,
                        "data dump: snapshot file over the size limit; exporting it in {} pieces",
                        pieces.len()
                    );
                    exporter.delete(&key).await?;
                    todo.extend(pieces.into_iter().rev());
                    continue;
                }
                warn!(
                    key,
                    bytes = written.bytes,
                    "data dump: snapshot file over the size limit cannot be split further"
                );
            }
            files.push(FileEntry {
                key,
                kind: FileKind::Snapshot,
                generation: 0,
                partition: None,
                lo: None,
                hi: Some(now_hi),
                rows: written.rows,
                bytes: written.bytes,
                rows_by_partition: BTreeMap::new(),
                built_at: Utc::now(),
                min_match_id: None,
                max_match_id: None,
                min_start_time: None,
                max_start_time: None,
                columns: Some(column_count(columns)),
                old_generation: None,
            });
        }
        Ok(files)
    }

    /// `chunk` of a snapshot table cut into up to `parts` pieces at row quantiles of `column`.
    async fn split_snapshot(
        &self,
        exporter: &Exporter,
        name: &str,
        column: &str,
        chunk: compaction::Chunk,
        parts: usize,
        step: &str,
    ) -> Result<Vec<compaction::Chunk>, DumpError> {
        if parts < 2 {
            return Ok(vec![chunk]);
        }
        let bounds = exporter
            .fetch_u64s(
                &sql::snapshot_chunk_bounds(name, column, chunk, parts),
                &format!("{step}-bounds"),
            )
            .await?;
        Ok(chunk.split(&bounds))
    }

    /// Takes the table's state out of `manifest` for the export and puts it back however the
    /// export ends, so a failed table still publishes the progress it made.
    async fn export_incremental(
        &self,
        exporter: &Exporter,
        manifest: &mut Manifest,
        table: &TablePolicy,
        now_hi: i64,
        fold_due: bool,
    ) -> Result<(), DumpError> {
        let name = table.name;
        let columns = self.fetch_columns(exporter, name).await?;
        let mut state = manifest
            .tables
            .remove(name)
            .unwrap_or_else(|| TableState::new(PolicyKind::Incremental, columns.clone()));
        adopt_columns(name, &mut state, columns);
        state.merge_building();
        let result = self
            .export_incremental_state(exporter, manifest, &mut state, table, now_hi, fold_due)
            .await;
        manifest.tables.insert(name.to_owned(), state);
        result
    }

    /// Saves `manifest` with `state` as the table `name` as the tick's checkpoint.
    async fn checkpoint(&self, manifest: &Manifest, name: &str, state: &TableState) {
        let mut working = manifest.clone();
        working.tables.insert(name.to_owned(), state.clone());
        checkpoint::save(&self.redis, &redis_key("checkpoint"), &working).await;
    }

    #[expect(clippy::too_many_lines, reason = "one sequential export pipeline")]
    async fn export_incremental_state(
        &self,
        exporter: &Exporter,
        manifest: &Manifest,
        state: &mut TableState,
        table: &TablePolicy,
        now_hi: i64,
        fold_due: bool,
    ) -> Result<(), DumpError> {
        let Policy::Incremental {
            watermark,
            partition_expr,
            chunk_column,
        } = table.policy
        else {
            return Ok(());
        };
        let name = table.name;
        let sink = self.sink(name, &state.columns);
        let columns = column_count(&state.columns);
        state.watermark = Some(watermark.to_owned());
        state.partition_expr = Some(partition_expr.to_owned());
        let generations: Vec<u32> = (state.generation > 0)
            .then_some(state.generation)
            .into_iter()
            .chain(state.building)
            .collect();

        // Hourly deltas. The first run only sets the watermark: every base built from now on
        // covers everything up to it.
        match state.watermark_hi {
            None => state.watermark_hi = Some(now_hi),
            Some(mut lo) => {
                while lo < now_hi {
                    shutdown_check()?;
                    let hi = lo.saturating_add(HOUR).min(now_hi);
                    let mut entries = Vec::new();
                    for &generation in &generations {
                        let delta = ResidualExport {
                            name,
                            sink: &sink,
                            columns,
                            generation,
                            partition_expr,
                            watermark,
                            lo,
                            hi,
                            label: "delta",
                        };
                        entries.extend(self.export_delta(exporter, &delta).await?);
                    }
                    state.files.extend(entries);
                    state.watermark_hi = Some(hi);
                    lo = hi;
                    self.checkpoint(manifest, name, state).await;
                }
            }
        }
        let watermark_hi = state.watermark_hi.unwrap_or(now_hi);

        // Probe: raw rows per partition in ClickHouse (one column, cheap).
        let actual = exporter
            .partition_counts(
                &sql::table_partition_counts(name, partition_expr),
                &format!("{name}-probe"),
            )
            .await?;

        // Fold hourly deltas older than a day into one residual per generation.
        if fold_due {
            for &generation in &generations {
                let Some(fold) = compaction::plan_fold(
                    state,
                    generation,
                    watermark_hi.saturating_sub(self.config.fold_after_secs),
                ) else {
                    continue;
                };
                shutdown_check()?;
                let cutoffs = compaction::residual_cutoffs(state, generation, fold.lo);
                let residual = ResidualExport {
                    name,
                    sink: &sink,
                    columns,
                    generation,
                    partition_expr,
                    watermark,
                    lo: fold.lo,
                    hi: fold.hi,
                    label: "residual",
                };
                let files = self
                    .export_residual(exporter, &residual, &cutoffs, fold.bytes)
                    .await?;
                state.files.retain(|f| !fold.keys.contains(&f.key));
                state.files.extend(files);
                info!(
                    "data dump: {name} g{generation} folded {} hourly deltas",
                    fold.keys.len()
                );
                self.checkpoint(manifest, name, state).await;
            }
        }

        // Bounded rebuild work on the generation being built, or the current one.
        let target_gen = state.building.unwrap_or(state.generation);
        let params = Params {
            budget: self.config.rebuild_per_tick,
            // 10%, not 1%: a backfill kept partitions over 1% (~60k rows) every hour and
            // rewrote their ~10 GB bases almost hourly (2026-11-25). Pending rows are served
            // from deltas and residuals meanwhile.
            threshold_divisor: 10,
            threshold_min: 20_000,
            skip_pending_newest: 3,
            max_base_age_secs: self.config.max_base_age_secs,
        };
        let plan = compaction::plan_rebuilds(state, target_gen, &actual, watermark_hi, &params);
        let bounds = manifest::has_bounds_columns(&state.columns);
        for rebuild in plan {
            shutdown_check()?;
            let p = rebuild.partition;
            let base = BaseExport {
                name,
                sink: &sink,
                columns,
                generation: target_gen,
                range: sql::BaseRange {
                    partition_expr,
                    partition: p,
                    chunk_column,
                    chunk: compaction::Chunk::default(),
                },
                watermark,
                watermark_hi,
                bounds,
            };
            let estimate = compaction::estimate_base_bytes(
                state,
                p,
                actual.get(&p).copied().unwrap_or_default(),
            );
            // All files of the new base are written before the old ones are replaced, so a
            // failure halfway keeps the old base; its uploads are swept as unreferenced.
            let files = self.export_base(exporter, &base, estimate).await?;
            let chunks = files.len();
            state.files.retain(|f| {
                !(f.kind == FileKind::Base && f.generation == target_gen && f.partition == Some(p))
            });
            state.files.extend(files);
            info!(
                "data dump: {name} g{target_gen} rebuilt partition {p} in {chunks} files ({:?})",
                rebuild.reason
            );
            self.checkpoint(manifest, name, state).await;
        }

        // A building generation becomes current once every partition has a base.
        if let Some(building) = state.building
            && actual.keys().all(|&p| state.base(building, p).is_some())
        {
            info!("data dump: {name} generation {building} is complete");
            state.generation = building;
            state.building = None;
            state.side_by_side = false;
            state.status = TableStatus::Ready;
            state.files.retain(|f| f.generation == building);
        }

        // Drop increments every partition of which a base now covers, and bases of partitions
        // that no longer exist.
        for &generation in &generations {
            let covered = compaction::covered_files(state, generation);
            state.files.retain(|f| !covered.contains(&f.key));
        }
        state.files.retain(|f| {
            f.kind != FileKind::Base || f.partition.is_some_and(|p| actual.contains_key(&p))
        });

        // Re-export residuals that bases now mostly cover with only their uncovered rows, else
        // one residual over the size limit (from before residuals were split) in pieces.
        for &generation in &generations {
            let (repack, label) = match compaction::plan_repack(
                state,
                generation,
                compaction::REPACK_MIN_DEAD_BYTES,
                compaction::TARGET_FILE_BYTES,
            ) {
                Some(repack) => (repack, "repack"),
                None => match compaction::plan_resplit(state, generation) {
                    Some(resplit) => (resplit, "resplit"),
                    None => continue,
                },
            };
            shutdown_check()?;
            let cutoffs = compaction::residual_cutoffs(state, generation, repack.lo);
            let residual = ResidualExport {
                name,
                sink: &sink,
                columns,
                generation,
                partition_expr,
                watermark,
                lo: repack.lo,
                hi: repack.hi,
                label,
            };
            let files = self
                .export_residual(exporter, &residual, &cutoffs, repack.live_bytes)
                .await?;
            state.files.retain(|f| !repack.keys.contains(&f.key));
            info!(
                "data dump: {name} g{generation} {label}: {} residuals into {} files, ~{} MB covered by bases",
                repack.keys.len(),
                files.len(),
                repack.dead_bytes / 1_000_000
            );
            state.files.extend(files);
            self.checkpoint(manifest, name, state).await;
        }

        if bounds && let Err(e) = self.backfill_bounds(exporter, manifest, name, state).await {
            if matches!(e, DumpError::Shutdown) {
                return Err(e);
            }
            warn!("data dump: {name} bounds backfill failed: {e}");
        }
        Ok(())
    }

    /// Reads the `match_id` / `start_time` bounds of base files written before bases carried
    /// them, at most `BOUNDS_BACKFILL_PER_TICK` per tick. Each reads two column chunks of the
    /// file (~150 KB for a 400 MB `match_player` base).
    async fn backfill_bounds(
        &self,
        exporter: &Exporter,
        manifest: &Manifest,
        name: &str,
        state: &mut TableState,
    ) -> Result<(), DumpError> {
        let keys: Vec<String> = state
            .files
            .iter()
            .filter(|f| f.kind == FileKind::Base && !f.has_bounds())
            .take(BOUNDS_BACKFILL_PER_TICK)
            .map(|f| f.key.clone())
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        let mut done = 0usize;
        for key in &keys {
            shutdown_check()?;
            let bounds = exporter
                .file_bounds(key, &format!("{name}-bounds-{done}"))
                .await?;
            if let Some(f) = state.files.iter_mut().find(|f| f.key == *key) {
                f.set_bounds(bounds);
            }
            done = done.saturating_add(1);
            if done.is_multiple_of(100) {
                self.checkpoint(manifest, name, state).await;
            }
        }
        info!("data dump: {name} backfilled the bounds of {done} base files");
        self.checkpoint(manifest, name, state).await;
        Ok(())
    }

    /// Exports the rows of residual window `r` no base covers (`cutoffs`) as files of at most
    /// `compaction::MAX_FILE_BYTES`: split into watermark windows of about equal row counts by
    /// the `estimate`, and any file that still comes out too big is deleted and exported again
    /// in smaller windows.
    async fn export_residual(
        &self,
        exporter: &Exporter,
        r: &ResidualExport<'_>,
        cutoffs: &BTreeMap<u64, i64>,
        estimate: u64,
    ) -> Result<Vec<FileEntry>, DumpError> {
        let ResidualExport {
            name,
            sink,
            columns,
            generation,
            partition_expr,
            watermark,
            lo,
            hi,
            label,
        } = *r;
        let window = |lo: i64, hi: i64| sql::Residual {
            partition_expr,
            watermark,
            lo,
            hi,
            cutoffs,
        };
        let step = format!("{name}-g{generation}-{label}");
        let mut todo = self
            .split_residual(
                exporter,
                name,
                &window(lo, hi),
                compaction::chunk_count(estimate),
                &step,
            )
            .await?;
        // Popped from the back: export in watermark order.
        todo.reverse();
        let mut files = Vec::new();
        let mut seq = 0u32;
        while let Some((lo, hi)) = todo.pop() {
            shutdown_check()?;
            let residual = window(lo, hi);
            let key = self.data_key(&format!(
                "{name}/g{generation}/residual/{}-{}-{}",
                ts(lo),
                ts(hi),
                exporter.run_id
            ));
            let sql = sql::residual_export(sink, name, &key, &residual);
            let window_step = format!("{step}-{seq}");
            seq = seq.saturating_add(1);
            let Some(written) = exporter.export(&sql, &key, &window_step).await? else {
                continue;
            };
            if written.bytes > compaction::MAX_FILE_BYTES {
                let parts = compaction::chunk_count(written.bytes).max(2);
                let pieces = self
                    .split_residual(exporter, name, &residual, parts, &window_step)
                    .await?;
                if pieces.len() > 1 {
                    warn!(
                        key,
                        bytes = written.bytes,
                        "data dump: residual file over the size limit; exporting it in {} pieces",
                        pieces.len()
                    );
                    exporter.delete(&key).await?;
                    todo.extend(pieces.into_iter().rev());
                    continue;
                }
                warn!(
                    key,
                    bytes = written.bytes,
                    "data dump: residual file over the size limit cannot be split further"
                );
            }
            let increment = Increment {
                kind: FileKind::Residual,
                generation,
                lo,
                hi,
                columns,
            };
            files.push(
                exporter
                    .increment_entry(key, &written, &window_step, partition_expr, increment)
                    .await?,
            );
        }
        Ok(files)
    }

    /// Exports the hourly delta window `d` as files of at most `compaction::MAX_FILE_BYTES`:
    /// one file, or, when that comes out too big, the window cut at row quantiles of the
    /// watermark (the big file is deleted). A file over 512 MiB bypasses the edge cache, and
    /// R2 answers a range starting at its end with the whole object, which `DuckDB`'s vortex
    /// reader rejects (a 534 MiB delta of 2026-12-19 could not be read).
    async fn export_delta(
        &self,
        exporter: &Exporter,
        d: &ResidualExport<'_>,
    ) -> Result<Vec<FileEntry>, DumpError> {
        let ResidualExport {
            name,
            sink,
            columns,
            generation,
            partition_expr,
            watermark,
            lo,
            hi,
            label,
        } = *d;
        // A delta window is a residual window without cutoffs.
        let no_cutoffs = BTreeMap::new();
        let step = format!("{name}-g{generation}-{label}-{}", ts(hi));
        let mut todo = vec![(lo, hi)];
        let mut files = Vec::new();
        let mut seq = 0u32;
        while let Some((lo, hi)) = todo.pop() {
            shutdown_check()?;
            let key = self.data_key(&format!(
                "{name}/g{generation}/delta/{}-{}-{}",
                ts(lo),
                ts(hi),
                exporter.run_id
            ));
            let sql = sql::delta_export(sink, name, &key, watermark, lo, hi);
            let window_step = format!("{step}-{seq}");
            seq = seq.saturating_add(1);
            let Some(written) = exporter.export(&sql, &key, &window_step).await? else {
                continue;
            };
            if written.bytes > compaction::MAX_FILE_BYTES {
                let window = sql::Residual {
                    partition_expr,
                    watermark,
                    lo,
                    hi,
                    cutoffs: &no_cutoffs,
                };
                let parts = compaction::chunk_count(written.bytes).max(2);
                let pieces = self
                    .split_residual(exporter, name, &window, parts, &window_step)
                    .await?;
                if pieces.len() > 1 {
                    warn!(
                        key,
                        bytes = written.bytes,
                        "data dump: delta file over the size limit; exporting it in {} pieces",
                        pieces.len()
                    );
                    exporter.delete(&key).await?;
                    todo.extend(pieces.into_iter().rev());
                    continue;
                }
                warn!(
                    key,
                    bytes = written.bytes,
                    "data dump: delta file over the size limit cannot be split further"
                );
            }
            let increment = Increment {
                kind: FileKind::Delta,
                generation,
                lo,
                hi,
                columns,
            };
            files.push(
                exporter
                    .increment_entry(key, &written, &window_step, partition_expr, increment)
                    .await?,
            );
        }
        Ok(files)
    }

    /// Residual window `r` cut into up to `parts` windows at row quantiles of the watermark.
    async fn split_residual(
        &self,
        exporter: &Exporter,
        name: &str,
        r: &sql::Residual<'_>,
        parts: usize,
        step: &str,
    ) -> Result<Vec<(i64, i64)>, DumpError> {
        if parts < 2 {
            return Ok(vec![(r.lo, r.hi)]);
        }
        let bounds: Vec<i64> = exporter
            .fetch_u64s(
                &sql::residual_bounds(name, r, parts),
                &format!("{step}-bounds"),
            )
            .await?
            .into_iter()
            .filter_map(|b| i64::try_from(b).ok())
            .collect();
        Ok(compaction::split_window(r.lo, r.hi, &bounds))
    }

    /// Exports one partition's base as files of at most `compaction::MAX_FILE_BYTES`: split
    /// into chunk-column ranges of about equal row counts by the `estimate`, and any file that
    /// still comes out too big is deleted and exported again in smaller pieces.
    async fn export_base(
        &self,
        exporter: &Exporter,
        base: &BaseExport<'_>,
        estimate: u64,
    ) -> Result<Vec<FileEntry>, DumpError> {
        let BaseExport {
            name,
            sink,
            columns,
            generation,
            range,
            watermark,
            watermark_hi,
            bounds,
        } = *base;
        let p = range.partition;
        let step = format!("{name}-g{generation}-base-{p}");
        let mut todo = self
            .split_chunk(
                exporter,
                name,
                &range,
                compaction::chunk_count(estimate),
                &step,
            )
            .await?;
        // Popped from the back: export in chunk-column order.
        todo.reverse();
        let mut files = Vec::new();
        let mut seq = 0u32;
        while let Some(chunk) = todo.pop() {
            shutdown_check()?;
            let range = sql::BaseRange { chunk, ..range };
            let key = self.data_key(&format!(
                "{name}/g{generation}/base/part-{p}/{}-{}-{seq}",
                ts(watermark_hi),
                exporter.run_id
            ));
            let sql = sql::base_export(sink, name, &key, &range, watermark, watermark_hi);
            let chunk_step = format!("{step}-{seq}");
            seq = seq.saturating_add(1);
            let Some(written) = exporter.export(&sql, &key, &chunk_step).await? else {
                continue;
            };
            if written.bytes > compaction::MAX_FILE_BYTES {
                let parts = compaction::chunk_count(written.bytes).max(2);
                let pieces = self
                    .split_chunk(exporter, name, &range, parts, &chunk_step)
                    .await?;
                if pieces.len() > 1 {
                    warn!(
                        key,
                        bytes = written.bytes,
                        "data dump: base file over the size limit; exporting it in {} pieces",
                        pieces.len()
                    );
                    exporter.delete(&key).await?;
                    todo.extend(pieces.into_iter().rev());
                    continue;
                }
                warn!(
                    key,
                    bytes = written.bytes,
                    "data dump: base file over the size limit cannot be split further"
                );
            }
            let mut entry = FileEntry {
                key,
                kind: FileKind::Base,
                generation,
                partition: Some(p),
                lo: None,
                hi: Some(watermark_hi),
                rows: written.rows,
                bytes: written.bytes,
                rows_by_partition: BTreeMap::new(),
                built_at: Utc::now(),
                min_match_id: None,
                max_match_id: None,
                min_start_time: None,
                max_start_time: None,
                columns: Some(columns),
                old_generation: None,
            };
            if bounds {
                entry.set_bounds(
                    exporter
                        .file_bounds(&entry.key, &format!("{chunk_step}-bounds"))
                        .await?,
                );
            }
            files.push(entry);
        }
        Ok(files)
    }

    /// `range`'s chunk cut into up to `parts` pieces at row quantiles of the chunk column.
    async fn split_chunk(
        &self,
        exporter: &Exporter,
        name: &str,
        range: &sql::BaseRange<'_>,
        parts: usize,
        step: &str,
    ) -> Result<Vec<compaction::Chunk>, DumpError> {
        if parts < 2 {
            return Ok(vec![range.chunk]);
        }
        let bounds = exporter
            .fetch_u64s(
                &sql::chunk_bounds(name, range, parts),
                &format!("{step}-bounds"),
            )
            .await?;
        Ok(range.chunk.split(&bounds))
    }

    /// Rewrites the sample file of table `name` when it has none, the table's columns changed
    /// or it is a day old. Best effort: the sample only feeds previews.
    async fn refresh_sample(&self, exporter: &Exporter, manifest: &mut Manifest, name: &str) {
        let Some(state) = manifest.tables.get_mut(name) else {
            return;
        };
        let columns = column_count(&state.columns);
        if state.sample.as_ref().is_some_and(|s| {
            s.columns == columns && Utc::now().signed_duration_since(s.built_at) < SAMPLE_EVERY
        }) {
            return;
        }
        let key = self.key(&format!(
            "tables/{name}/sample/{}-{}.parquet",
            ts(Utc::now().timestamp()),
            exporter.run_id
        ));
        let sql = sql::sample_export(&self.config.named_collection, name, &key, SAMPLE_ROWS);
        match exporter
            .export_as(
                &sql,
                &key,
                &format!("{name}-sample"),
                sql::FileFormat::Parquet,
            )
            .await
        {
            Ok(Some(written)) => {
                state.sample = Some(Sample {
                    key,
                    rows: written.rows,
                    bytes: written.bytes,
                    columns,
                    built_at: Utc::now(),
                });
            }
            Ok(None) => {}
            Err(e) => warn!("data dump: {name} sample export failed: {e}"),
        }
    }

    /// Builds the catalog and uploads it as the versioned and the current object.
    async fn build_catalog(
        &self,
        manifest: &Manifest,
        version: u64,
        run_id: &str,
    ) -> Result<PublishedCatalog, DumpError> {
        let dir = self.work_dir.join(run_id);
        let built = tokio::task::spawn_blocking({
            let dir = dir.clone();
            let manifest = manifest.clone();
            move || catalog::build(&dir, &manifest)
        })
        .await?;
        let result = async {
            let built = built?;
            // Shared by both uploads without copying the file.
            let bytes = bytes::Bytes::from(tokio::fs::read(&built.path).await?);
            let versioned = self.key(&format!("catalog/{version}.{CATALOG_EXTENSION}"));
            let current = self.key(&format!("catalog.{CATALOG_EXTENSION}"));
            for (key, cache_control) in [
                (&versioned, "max-age=31536000, immutable"),
                (&current, "max-age=60"),
            ] {
                self.store
                    .put_opts(
                        &Path::from(key.as_str()),
                        PutPayload::from(bytes.clone()),
                        PutOptions {
                            attributes: Attributes::from_iter([
                                (Attribute::ContentType, "application/octet-stream"),
                                (Attribute::CacheControl, cache_control),
                            ]),
                            ..Default::default()
                        },
                    )
                    .await?;
            }
            Ok(PublishedCatalog {
                key: versioned,
                duckdb_version: built.duckdb_version,
                views: built.views,
            })
        }
        .await;
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
            warn!("data dump: failed to remove {dir:?}: {e}");
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_retyped_column_builds_a_second_copy() {
        let column = |name: &str, ch_type: &str| Column {
            name: name.to_owned(),
            ch_type: ch_type.to_owned(),
            comment: None,
        };
        let state = || {
            let mut state = TableState::new(
                PolicyKind::Incremental,
                vec![column("a", "UInt8"), column("b", "UInt8")],
            );
            state.generation = 1;
            state
        };
        let mut replaced = state();
        adopt_columns(
            "t",
            &mut replaced,
            vec![column("a", "UInt8"), column("c", "String")],
        );
        assert_eq!((replaced.generation, replaced.building), (2, None));
        let mut retyped = state();
        adopt_columns(
            "t",
            &mut retyped,
            vec![column("a", "UInt8"), column("b", "String")],
        );
        assert_eq!((retyped.generation, retyped.building), (1, Some(2)));
        assert!(retyped.side_by_side);
    }
}
