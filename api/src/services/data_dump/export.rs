//! Runs one export statement and measures the object it produced.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Utc;
use clickhouse::Row;
use object_store::path::Path;
use object_store::{ObjectStore, ObjectStoreExt as _};
use serde::Deserialize;
use tracing::info;

use super::DumpError;
use super::manifest::{FileBounds, FileEntry, FileKind, LakeFormat};
use super::sql::{self, LOG_COMMENT};

pub(crate) struct Exporter {
    pub(crate) ch: clickhouse::Client,
    pub(crate) store: Arc<dyn ObjectStore>,
    pub(crate) named_collection: String,
    /// Format of the files this exporter writes and reads back.
    pub(crate) format: LakeFormat,
    pub(crate) run_id: String,
}

pub(crate) struct Exported {
    pub(crate) rows: u64,
    pub(crate) bytes: u64,
}

/// The time window and generation of a delta or residual file, which span every partition.
pub(crate) struct Increment {
    pub(crate) kind: FileKind,
    pub(crate) generation: u32,
    pub(crate) lo: i64,
    pub(crate) hi: i64,
    /// Number of the table's columns (see `FileEntry::columns`).
    pub(crate) columns: u32,
}

#[derive(Row, Deserialize)]
struct PartitionRow {
    p: u64,
    rows: u64,
}

impl Exporter {
    fn query(&self, sql: &str, step: &str) -> clickhouse::query::Query {
        self.ch
            .query(sql)
            .with_setting("query_id", format!("{}-{step}", self.run_id))
            .with_setting("log_comment", LOG_COMMENT)
    }

    pub(crate) async fn execute(&self, sql: &str, step: &str) -> Result<(), DumpError> {
        self.query(sql, step).execute().await?;
        Ok(())
    }

    pub(crate) async fn fetch_i64(&self, sql: &str, step: &str) -> Result<i64, DumpError> {
        Ok(self.query(sql, step).fetch_one::<i64>().await?)
    }

    pub(crate) async fn fetch_u64s(&self, sql: &str, step: &str) -> Result<Vec<u64>, DumpError> {
        Ok(self.query(sql, step).fetch_one::<Vec<u64>>().await?)
    }

    /// `match_id` / `start_time` bounds of an uploaded file.
    pub(crate) async fn file_bounds(&self, key: &str, step: &str) -> Result<FileBounds, DumpError> {
        Ok(self
            .query(
                &sql::file_bounds(&self.named_collection, self.format, key),
                step,
            )
            .fetch_one::<FileBounds>()
            .await?)
    }

    pub(crate) async fn delete(&self, key: &str) -> Result<(), DumpError> {
        self.store.delete(&Path::from(key)).await?;
        Ok(())
    }

    pub(crate) async fn partition_counts(
        &self,
        sql: &str,
        step: &str,
    ) -> Result<BTreeMap<u64, u64>, DumpError> {
        Ok(self
            .query(sql, step)
            .fetch_all::<PartitionRow>()
            .await?
            .into_iter()
            .map(|r| (r.p, r.rows))
            .collect())
    }

    /// Runs an `INSERT INTO FUNCTION s3(...)` and returns the size of the object it wrote, or
    /// `None` when the statement selected no rows (the empty object, if any, is removed).
    pub(crate) async fn export(
        &self,
        sql: &str,
        key: &str,
        step: &str,
    ) -> Result<Option<Exported>, DumpError> {
        self.export_as(sql, key, step, self.format).await
    }

    /// [`Self::export`] of a file in `format`, which need not be the lake's (sample files).
    pub(crate) async fn export_as(
        &self,
        sql: &str,
        key: &str,
        step: &str,
        format: LakeFormat,
    ) -> Result<Option<Exported>, DumpError> {
        let started = std::time::Instant::now();
        self.execute(sql, step).await?;
        let path = Path::from(key);
        let bytes = match self.store.head(&path).await {
            Ok(meta) => meta.size,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let rows = self
            .fetch_i64(
                &sql::file_rows(&self.named_collection, format, key),
                &format!("{step}-rows"),
            )
            .await?
            .try_into()
            .unwrap_or(0);
        if rows == 0 {
            self.store.delete(&path).await?;
            return Ok(None);
        }
        info!(
            key,
            rows,
            bytes,
            secs = started.elapsed().as_secs(),
            "data dump exported"
        );
        Ok(Some(Exported { rows, bytes }))
    }

    /// Exports an increment file (see [`Self::export`]) and counts its rows per partition.
    pub(crate) async fn export_increment(
        &self,
        sql: &str,
        key: String,
        step: &str,
        partition_expr: &str,
        increment: Increment,
    ) -> Result<Option<FileEntry>, DumpError> {
        let Some(written) = self.export(sql, &key, step).await? else {
            return Ok(None);
        };
        self.increment_entry(key, &written, step, partition_expr, increment)
            .await
            .map(Some)
    }

    /// The manifest entry of an exported increment file, with its rows per partition.
    pub(crate) async fn increment_entry(
        &self,
        key: String,
        written: &Exported,
        step: &str,
        partition_expr: &str,
        increment: Increment,
    ) -> Result<FileEntry, DumpError> {
        let rows_by_partition = self
            .partition_counts(
                &sql::file_partition_counts(
                    &self.named_collection,
                    self.format,
                    &key,
                    partition_expr,
                ),
                step,
            )
            .await?;
        Ok(FileEntry {
            key,
            kind: increment.kind,
            generation: increment.generation,
            partition: None,
            lo: Some(increment.lo),
            hi: Some(increment.hi),
            rows: written.rows,
            bytes: written.bytes,
            rows_by_partition,
            built_at: Utc::now(),
            min_match_id: None,
            max_match_id: None,
            min_start_time: None,
            max_start_time: None,
            columns: Some(increment.columns),
        })
    }
}
