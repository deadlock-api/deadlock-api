//! `manifest.json`: the single source of truth for what is published on the lake.
//!
//! The manifest is the only object that is ever overwritten. It is written with an
//! `If-Match` precondition on the `ETag` it was read with, so two API replicas can never
//! publish on top of each other even if the redis lease is lost.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use object_store::path::Path;
use object_store::{
    Attribute, Attributes, ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, PutPayload,
    UpdateVersion,
};
use serde::{Deserialize, Serialize};

use super::DumpError;
use super::sql::vortex_type;

pub(crate) const FORMAT_VERSION: u32 = 1;

/// Extension of the data files.
pub(crate) const DATA_EXTENSION: &str = "vortex";
/// Extension of the catalog file readers attach.
pub(crate) const CATALOG_EXTENSION: &str = "duckdb";

/// File format of the lake's data files, written to the manifest as `format`. Manifests of the
/// retired Parquet lake (`parquet`, or no `format` at all) fail to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LakeFormat {
    /// Vortex files with a plain read-only `DuckDB` catalog of views over `read_vortex`.
    Vortex,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub(crate) format_version: u32,
    /// Increments on every publish.
    pub(crate) version: u64,
    pub(crate) generated_at: Option<DateTime<Utc>>,
    /// Base URL every `key` is served under (no trailing slash).
    pub(crate) public_url: String,
    /// Format of every data file.
    pub(crate) format: LakeFormat,
    /// Key of the current `DuckDB` catalog, if one has been built.
    pub(crate) catalog: Option<String>,
    /// `DuckDB` version the catalog was written with; readers need at least this version.
    pub(crate) duckdb_version: Option<String>,
    pub(crate) last_fold_at: Option<DateTime<Utc>>,
    pub(crate) tables: BTreeMap<String, TableState>,
    /// Views of the current catalog by `<schema>.<name>` (`<name>` in the default schema), so
    /// readers that query the files directly can create them too.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) views: BTreeMap<String, ViewState>,
}

impl Manifest {
    pub(crate) fn empty(public_url: &str) -> Self {
        Self {
            format_version: FORMAT_VERSION,
            version: 0,
            generated_at: None,
            public_url: public_url.trim_end_matches('/').to_owned(),
            format: LakeFormat::Vortex,
            catalog: None,
            duckdb_version: None,
            last_fold_at: None,
            tables: BTreeMap::new(),
            views: BTreeMap::new(),
        }
    }

    pub(crate) fn url(&self, key: &str) -> String {
        format!("{}/{key}", self.public_url)
    }

    /// Every data object the manifest references (catalog excluded), sample files included.
    pub(crate) fn referenced_keys(&self) -> impl Iterator<Item = &str> {
        self.tables.values().flat_map(|t| {
            t.files
                .iter()
                .map(|f| f.key.as_str())
                .chain(t.sample.as_ref().map(|s| s.key.as_str()))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PolicyKind {
    Incremental,
    Snapshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TableStatus {
    /// No complete generation yet (initial load or breaking schema change in progress).
    Building,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Column {
    pub(crate) name: String,
    #[serde(rename = "type")]
    pub(crate) ch_type: String,
    /// Comment of the base table column, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) comment: Option<String>,
}

impl Column {
    /// What readers depend on: the name and the type the files store. A comment change is not a
    /// schema change, and neither is a new enum value, as enums are stored as strings.
    pub(crate) fn shape(&self) -> (&str, String) {
        (&self.name, vortex_type(&self.ch_type))
    }
}

/// A view of the catalog, as readers create it over their own copies of the tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ViewState {
    /// Its `SELECT` as the catalog stores it: tables and views of the catalog by their
    /// unqualified names, other views by their key.
    pub(crate) sql: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) comment: Option<String>,
    /// Columns with their `DuckDB` types.
    pub(crate) columns: Vec<Column>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TableState {
    pub(crate) policy: PolicyKind,
    pub(crate) status: TableStatus,
    /// Columns of the `dump.<table>` view, in order.
    pub(crate) columns: Vec<Column>,
    /// Watermark column and partition expression (incremental tables only), so readers can
    /// reproduce the "latest row wins" rule without reading the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) watermark: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) partition_expr: Option<String>,
    /// Generation readers should use; `0` while the first one is still building.
    #[serde(default)]
    pub(crate) generation: u32,
    /// Generation whose bases are still being built (initial load or schema change).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) building: Option<u32>,
    /// `building` changes the type of a column the current generation has too, so no view can
    /// read files of both: the current one stays complete until the new one is.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub(crate) side_by_side: bool,
    /// `hi` of the last exported delta window (unix seconds). Rows with
    /// `watermark <= watermark_hi` are covered by the published files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) watermark_hi: Option<i64>,
    #[serde(default)]
    pub(crate) files: Vec<FileEntry>,
    /// A small Parquet file of the table's first rows, for readers without
    /// a Vortex reader such as the website's `DuckDB`-Wasm preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sample: Option<Sample>,
}

/// See [`TableState::sample`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sample {
    pub(crate) key: String,
    pub(crate) rows: u64,
    pub(crate) bytes: u64,
    /// Number of the table's columns when it was written.
    pub(crate) columns: u32,
    pub(crate) built_at: DateTime<Utc>,
}

impl TableState {
    pub(crate) const fn new(policy: PolicyKind, columns: Vec<Column>) -> Self {
        Self {
            policy,
            status: TableStatus::Building,
            columns,
            watermark: None,
            partition_expr: None,
            generation: 0,
            building: None,
            side_by_side: false,
            watermark_hi: None,
            files: Vec::new(),
            sample: None,
        }
    }

    /// Starts `next` as the current generation without a second copy of the table: files that
    /// `is_old` says have the previous schema stay published until they are replaced one by one.
    pub(crate) fn migrate_in_place(&mut self, next: u32, is_old: impl Fn(&FileEntry) -> bool) {
        for f in &mut self.files {
            if is_old(f) {
                f.old_generation.get_or_insert(f.generation);
            }
            f.generation = next;
        }
        self.generation = next;
        self.building = None;
    }

    /// Turns a generation being built next to the current one into an in-place migration:
    /// partitions it has a base of lose their old one. The current generation's increments
    /// reach back to its older bases, so they cover the new bases too, and the building
    /// generation's own increments are duplicates.
    pub(crate) fn merge_building(&mut self) {
        let Some(building) = self.building else {
            return;
        };
        if self.generation == 0 || self.side_by_side {
            return;
        }
        let built: BTreeSet<u64> = self
            .files_of(building, FileKind::Base)
            .filter_map(|f| f.partition)
            .collect();
        self.files.retain(|f| {
            let is_base = f.kind == FileKind::Base;
            if f.generation == building {
                is_base
            } else {
                !(is_base && f.partition.is_some_and(|p| built.contains(&p)))
            }
        });
        let columns = Some(column_count(&self.columns));
        self.migrate_in_place(building, |f| f.columns != columns);
    }

    /// The files a partition's base is split into; one rebuild writes and replaces them
    /// together, so they share `hi`.
    pub(crate) fn base_files(
        &self,
        generation: u32,
        partition: u64,
    ) -> impl Iterator<Item = &FileEntry> {
        self.files.iter().filter(move |f| {
            f.kind == FileKind::Base && f.generation == generation && f.partition == Some(partition)
        })
    }

    /// A partition's base over all its files, `None` when it has none.
    pub(crate) fn base(&self, generation: u32, partition: u64) -> Option<Base> {
        let mut files = self.base_files(generation, partition);
        let first = files.next()?;
        let init = Base {
            hi: first.hi,
            rows: first.rows,
            bytes: first.bytes,
        };
        Some(files.fold(init, |b, f| Base {
            // The oldest file bounds what the base covers (they are all equal).
            hi: b.hi.zip(f.hi).map(|(a, c)| a.min(c)),
            rows: b.rows.saturating_add(f.rows),
            bytes: b.bytes.saturating_add(f.bytes),
        }))
    }

    pub(crate) fn files_of(
        &self,
        generation: u32,
        kind: FileKind,
    ) -> impl Iterator<Item = &FileEntry> {
        self.files
            .iter()
            .filter(move |f| f.generation == generation && f.kind == kind)
    }

    /// Delta and residual files of a generation: everything not covered by a base.
    pub(crate) fn increments(&self, generation: u32) -> impl Iterator<Item = &FileEntry> {
        self.files.iter().filter(move |f| {
            f.generation == generation && matches!(f.kind, FileKind::Delta | FileKind::Residual)
        })
    }

    /// Files readers of the current generation should union.
    pub(crate) fn published_files(&self) -> Vec<&FileEntry> {
        match self.policy {
            PolicyKind::Snapshot => self.files.iter().collect(),
            PolicyKind::Incremental => self
                .files
                .iter()
                .filter(|f| f.generation == self.generation)
                .collect(),
        }
    }
}

/// Summary of a partition's base files (see [`TableState::base`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Base {
    pub(crate) hi: Option<i64>,
    pub(crate) rows: u64,
    pub(crate) bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FileKind {
    /// One partition (or a sort-key range of it), exported with `FINAL`, rows with
    /// `watermark <= hi`. Large partitions are split into several base files.
    Base,
    /// Rows with `watermark` in `(lo, hi]`, one hourly window, any partition.
    Delta,
    /// Folded hourly deltas: rows in `(lo, hi]` not yet covered by a base.
    Residual,
    /// Full table export.
    Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FileEntry {
    pub(crate) key: String,
    pub(crate) kind: FileKind,
    #[serde(default)]
    pub(crate) generation: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) partition: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lo: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) hi: Option<i64>,
    pub(crate) rows: u64,
    pub(crate) bytes: u64,
    /// Rows per partition (delta and residual files), used to decide which partitions need
    /// a rebuild and when the file is fully covered.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) rows_by_partition: BTreeMap<u64, u64>,
    pub(crate) built_at: DateTime<Utc>,
    /// Smallest and largest `match_id` and `start_time` (unix seconds) in the file, so readers
    /// can pick the files of a match id or time range without opening them. Set on base files
    /// of tables that have both columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) min_match_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_match_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) min_start_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_start_time: Option<i64>,
    /// Number of the table's columns when the file was written. Within a generation the columns
    /// only grow (any other change starts a new one), so files with the same count share a
    /// schema; the Vortex catalog reads each such group with its own `read_vortex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) columns: Option<u32>,
    /// The generation it was written for, when the schema has changed since. The file stays
    /// published until a rebuild (bases, before any other work) or compaction replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) old_generation: Option<u32>,
}

/// The column count [`FileEntry::columns`] records.
pub(crate) fn column_count(columns: &[Column]) -> u32 {
    u32::try_from(columns.len()).unwrap_or(u32::MAX)
}

impl FileEntry {
    pub(crate) const fn set_bounds(&mut self, bounds: FileBounds) {
        self.min_match_id = Some(bounds.min_match_id);
        self.max_match_id = Some(bounds.max_match_id);
        self.min_start_time = Some(bounds.min_start_time);
        self.max_start_time = Some(bounds.max_start_time);
    }

    pub(crate) const fn has_bounds(&self) -> bool {
        self.min_match_id.is_some()
            && self.max_match_id.is_some()
            && self.min_start_time.is_some()
            && self.max_start_time.is_some()
    }
}

/// Columns [`FileBounds`] is read from.
pub(crate) const BOUNDS_COLUMNS: [&str; 2] = ["match_id", "start_time"];

/// Whether a table's files can carry [`FileBounds`].
pub(crate) fn has_bounds_columns(columns: &[Column]) -> bool {
    BOUNDS_COLUMNS
        .iter()
        .all(|c| columns.iter().any(|col| col.name == *c))
}

/// `match_id` and `start_time` bounds of one file (see [`FileEntry::min_match_id`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clickhouse::Row, Deserialize)]
pub(crate) struct FileBounds {
    pub(crate) min_match_id: u64,
    pub(crate) max_match_id: u64,
    pub(crate) min_start_time: i64,
    pub(crate) max_start_time: i64,
}

/// The manifest together with the `ETag` it was read with.
pub(crate) struct LoadedManifest {
    pub(crate) manifest: Manifest,
    pub(crate) e_tag: Option<String>,
}

pub(crate) async fn load(
    store: &Arc<dyn ObjectStore>,
    key: &str,
    public_url: &str,
) -> Result<LoadedManifest, DumpError> {
    match store.get(&Path::from(key)).await {
        Ok(result) => {
            let e_tag = result.meta.e_tag.clone();
            let bytes = result.bytes().await?;
            let manifest: Manifest = serde_json::from_slice(&bytes)?;
            if manifest.format_version != FORMAT_VERSION {
                return Err(DumpError::ManifestFormat(manifest.format_version));
            }
            Ok(LoadedManifest { manifest, e_tag })
        }
        Err(object_store::Error::NotFound { .. }) => Ok(LoadedManifest {
            manifest: Manifest::empty(public_url),
            e_tag: None,
        }),
        Err(e) => Err(e.into()),
    }
}

/// Publishes the manifest, failing with [`DumpError::ManifestConflict`] if it changed since
/// it was loaded. Returns the new `ETag`.
pub(crate) async fn publish(
    store: &Arc<dyn ObjectStore>,
    key: &str,
    manifest: &Manifest,
    e_tag: Option<&str>,
) -> Result<Option<String>, DumpError> {
    let mode = e_tag.map_or(PutMode::Create, |e_tag| {
        PutMode::Update(UpdateVersion {
            e_tag: Some(e_tag.to_owned()),
            version: None,
        })
    });
    let body = serde_json::to_vec_pretty(manifest)?;
    let result = store
        .put_opts(
            &Path::from(key),
            PutPayload::from(body),
            PutOptions {
                mode,
                attributes: Attributes::from_iter([
                    (Attribute::ContentType, "application/json"),
                    (Attribute::CacheControl, "max-age=60"),
                ]),
                ..Default::default()
            },
        )
        .await;
    match result {
        Ok(r) => Ok(r.e_tag),
        Err(
            object_store::Error::Precondition { .. } | object_store::Error::AlreadyExists { .. },
        ) => Err(DumpError::ManifestConflict),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_enum_value_keeps_the_shape() {
        let column = |ch_type: &str| Column {
            name: "match_mode".to_owned(),
            ch_type: ch_type.to_owned(),
            comment: None,
        };
        let narrow = column("Enum8('Invalid' = 0)");
        let wide = column("Enum8('Invalid' = 0, 'DevMM1' = 9)");
        assert_eq!(narrow.shape(), wide.shape());
        assert_ne!(narrow.shape(), column("UInt8").shape());
    }

    #[test]
    fn manifest_round_trips_through_json() {
        let mut manifest = Manifest::empty("https://data.example.com/");
        let mut table = TableState::new(
            PolicyKind::Incremental,
            vec![Column {
                name: "match_id".to_owned(),
                ch_type: "UInt64".to_owned(),
                comment: None,
            }],
        );
        table.files.push(FileEntry {
            key: "v2/tables/match_player/g1/delta/a.vortex".to_owned(),
            kind: FileKind::Delta,
            generation: 1,
            partition: None,
            lo: Some(10),
            hi: Some(20),
            rows: 3,
            bytes: 100,
            rows_by_partition: BTreeMap::from([(5, 3)]),
            built_at: Utc::now(),
            min_match_id: None,
            max_match_id: None,
            min_start_time: None,
            max_start_time: None,
            columns: Some(1),
            old_generation: None,
        });
        table.files.push(FileEntry {
            key: "v2/tables/match_player/g1/base/part-5/b.vortex".to_owned(),
            kind: FileKind::Base,
            generation: 1,
            partition: Some(5),
            lo: None,
            hi: Some(20),
            rows: 3,
            bytes: 100,
            rows_by_partition: BTreeMap::new(),
            built_at: Utc::now(),
            min_match_id: None,
            max_match_id: None,
            min_start_time: None,
            max_start_time: None,
            columns: Some(1),
            old_generation: None,
        });
        if let Some(base) = table.files.get_mut(1) {
            base.set_bounds(FileBounds {
                min_match_id: 5_000_001,
                max_match_id: 5_999_999,
                min_start_time: 100,
                max_start_time: 200,
            });
        }
        table.sample = Some(Sample {
            key: "v2/tables/match_player/sample/c.parquet".to_owned(),
            rows: 100,
            bytes: 10,
            columns: 1,
            built_at: Utc::now(),
        });
        manifest.tables.insert("match_player".to_owned(), table);

        let json = serde_json::to_string(&manifest).unwrap();
        let back: Manifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.public_url, "https://data.example.com");
        assert_eq!(back.format, LakeFormat::Vortex);
        assert!(json.contains(r#""format":"vortex""#), "{json}");
        assert_eq!(back.tables["match_player"].files[0].columns, Some(1));
        assert_eq!(
            manifest.referenced_keys().collect::<Vec<_>>(),
            [
                "v2/tables/match_player/g1/delta/a.vortex",
                "v2/tables/match_player/g1/base/part-5/b.vortex",
                "v2/tables/match_player/sample/c.parquet",
            ]
        );
        assert_eq!(
            back.tables["match_player"].files[0].rows_by_partition[&5],
            3
        );
        let delta = &back.tables["match_player"].files[0];
        assert!(!delta.has_bounds());
        assert!(!json.contains("\"min_match_id\":null"));
        let base = &back.tables["match_player"].files[1];
        assert!(base.has_bounds());
        assert_eq!(base.min_match_id, Some(5_000_001));
        assert_eq!(base.max_start_time, Some(200));
        assert_eq!(
            manifest.url("v2/x.vortex"),
            "https://data.example.com/v2/x.vortex"
        );
    }

    #[test]
    fn parquet_manifests_are_rejected() {
        let manifest = |format: &str| {
            format!(
                r#"{{"format_version":1,"version":3,"generated_at":null,"public_url":"https://x",
                {format}"catalog":null,"duckdb_version":null,"last_fold_at":null,"tables":{{}}}}"#
            )
        };
        serde_json::from_str::<Manifest>(&manifest("")).unwrap_err();
        serde_json::from_str::<Manifest>(&manifest(r#""format":"parquet","#)).unwrap_err();
        let vortex: Manifest = serde_json::from_str(&manifest(r#""format":"vortex","#)).unwrap();
        assert_eq!(vortex.format, LakeFormat::Vortex);
    }
}
