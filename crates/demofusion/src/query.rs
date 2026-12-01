//! Run a SQL query over a demo file and stream the result rows back.
//!
//! [`query`] is the only entrypoint: it parses the demo once, collects only the
//! columns the query references into in-memory Arrow tables, and returns a
//! stream of the query's result batches.
//!
//! # Example
//!
//! ```ignore
//! let demo = bytes::Bytes::from(std::fs::read("match.dem")?);
//! let stream = demofusion::query(
//!     demo,
//!     "SELECT tick, entity_index, \"m_iHealth\" FROM CCitadelPlayerPawn",
//! )
//! .await?;
//! ```

use core::pin::Pin;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::task::{Context, Poll};
use core::time::Duration;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use bytes::Bytes;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::common::tree_node::{TreeNode as _, TreeNodeRecursion};
use datafusion::datasource::MemTable;
use datafusion::error::DataFusionError;
use datafusion::execution::context::SQLOptions;
use datafusion::execution::memory_pool::MemoryReservation;
use datafusion::execution::{RecordBatchStream, SendableRecordBatchStream};
use datafusion::logical_expr::LogicalPlan;
use datafusion::prelude::SessionConfig;
use futures::Stream;
use rayon::prelude::*;
use tracing::debug;

use super::error::{DemoError, Result};
use super::events::{EventType, event_schema};
use super::schema::EntitySchema;
use super::session::{MEMORY_POOL_BYTES, pool_available, reservation, session_context};
use super::table_extractor::extract_table_names;
use super::visitor::{
    BuildStream, CollectedBatches, CollectingVisitor, SyncDemoStream, discover_schemas_from_demo,
    index_full_packets, parse_shared_state, sync_parser,
};

/// Threads parsing demo segments, shared by every concurrent demo query. The API shares the host
/// with `ClickHouse`, so a query must not fan out over every core the way rayon's global pool does.
const PARSE_THREADS: usize = 8;

/// `DataFusion` partitions per demo query. Its operators run on the API's tokio workers, so the
/// default (one per core) lets a single query crowd out request handling.
const QUERY_PARTITIONS: usize = 4;

/// How long a query waits for room in the shared memory pool before it fails. A parse that runs out
/// of room is dropped and retried once its tables fit, so concurrent whole-match queries queue for
/// memory instead of failing (a re-parse costs ~1 s; the demo download is not repeated).
const MEMORY_WAIT: Duration = Duration::from_mins(2);
const MEMORY_RETRY: Duration = Duration::from_millis(500);

/// Pool memory a parse leaves free for the operators of queries already streaming results (a
/// whole-match query's aggregates peak at ~0.4 GB). Without it a third parse can take the last
/// bytes and fail a running query's aggregate, which, unlike a parse, is not retried.
const OPERATOR_HEADROOM: usize = 1024 * 1024 * 1024;

static PARSE_POOL: LazyLock<core::result::Result<rayon::ThreadPool, rayon::ThreadPoolBuildError>> =
    LazyLock::new(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(PARSE_THREADS)
            .thread_name(|i| format!("demo-parse-{i}"))
            .build()
    });

/// Run `query` against a single parse of `demo` and return a stream of its
/// result batches.
///
/// The demo is parsed exactly once; only the columns the query
/// references are decoded. Results are streamed straight from `DataFusion` — never
/// collected into a `Vec<RecordBatch>`.
///
/// Every referenced table is collected into a single in-memory Arrow
/// `RecordBatch` — and only the columns the query actually needs are decoded.
/// The query then executes against those tables and its result is streamed
/// directly back.
///
/// # Errors
///
/// Returns an error if the table names cannot be extracted from `query`, the
/// demo cannot be parsed, or `DataFusion` fails to plan or execute the query
/// (see [`DemoError`](super::DemoError)).
pub async fn query(demo: Bytes, query: &str) -> Result<SendableRecordBatchStream> {
    query_stream::<SyncDemoStream>(demo, query).await
}

/// The shared batch pipeline, generic over the demo stream format `D` (a `.dem` file or a buffered
/// broadcast). The bytes are parsed once; only the columns the query references are decoded, and
/// only the entity types it references have Arrow schemas built (a demo defines hundreds).
async fn query_stream<D: BuildStream + 'static>(
    demo: Bytes,
    query: &str,
) -> Result<SendableRecordBatchStream> {
    let referenced: HashSet<String> = extract_table_names(query)?.into_iter().collect();

    let started = Instant::now();

    let discovered = {
        let (demo, referenced) = (demo.clone(), referenced.clone());
        off_runtime(move || discover_schemas_from_demo::<D>(demo, &referenced)).await?
    };
    let entity_schemas: Schemas = discovered
        .into_iter()
        .map(|s| (Arc::clone(&s.serializer_name), s))
        .collect();

    let (referenced_entities, event_types) = resolve_referenced(&referenced, &entity_schemas);
    let projections =
        discover_entity_projections(query, &referenced_entities, &event_types).await?;
    let entity_specs: Arc<[_]> = build_entity_specs(&referenced_entities, &projections).into();

    // What the query holds outside DataFusion's operators counts against the shared pool: the demo
    // bytes while they are parsed, then the parsed tables while the result streams.
    let demo_len = demo.len();
    let mut need = demo_len;
    let (collected, tables) = loop {
        let tables = Arc::new(reservation("demo tables")?);
        admit(&tables, need, started).await?;
        let parsed = Arc::new(AtomicUsize::new(0));
        let attempt = {
            let (demo, specs, events) =
                (demo.clone(), Arc::clone(&entity_specs), event_types.clone());
            let (tables, parsed) = (Arc::clone(&tables), Arc::clone(&parsed));
            off_runtime(move || {
                let budget = TableBudget {
                    tables: &tables,
                    parsed: &parsed,
                    demo_len,
                };
                parse_and_collect::<D>(&demo, &specs, &events, &budget)
            })
            .await
        };
        match attempt {
            Ok(collected) => break (collected, tables),
            Err(e) if is_out_of_memory(&e) && started.elapsed() < MEMORY_WAIT => {
                // Next time wait for room for at least what this attempt reached.
                need = need.max(parsed.load(Ordering::Relaxed).saturating_add(demo_len));
                debug!(
                    need,
                    "Demo tables did not fit the memory pool, waiting to re-parse"
                );
                drop(tables);
                tokio::time::sleep(MEMORY_RETRY).await;
            }
            Err(e) => return Err(e),
        }
    };
    // This was the last handle on the demo bytes (the caller moved its own in): from here on only
    // the parsed tables are held.
    drop(demo);
    let table_bytes = collected.memory_size();
    tables.try_resize(table_bytes)?;
    debug!(table_bytes, "Demo tables collected");

    let ctx = session_context(SessionConfig::new().with_target_partitions(QUERY_PARTITIONS))?;

    for schema in &referenced_entities {
        let arrow_schema = projected_entity_schema(schema, &projections)?;
        let table = multi_batch_table(
            arrow_schema,
            collected.entities.get(&schema.serializer_name),
        )?;
        ctx.register_table(&*schema.serializer_name, Arc::new(table))?;
    }

    for event_type in &event_types {
        let table_name = event_type.table_name();
        let Some(arrow_schema) = event_schema(table_name) else {
            continue;
        };
        let table = multi_batch_table(arrow_schema, collected.events.get(table_name))?;
        ctx.register_table(table_name, Arc::new(table))?;
    }

    let inner = ctx
        .sql_with_options(query, read_only_sql())
        .await?
        .execute_stream()
        .await?;
    Ok(Box::pin(ReservedStream {
        inner,
        _tables: tables,
    }))
}

/// Reserve `bytes` in `tables`, retrying until [`MEMORY_WAIT`] after `started` while other
/// queries hold the pool. A query that could never fit fails at once.
async fn admit(tables: &MemoryReservation, bytes: usize, started: Instant) -> Result<()> {
    if bytes > MEMORY_POOL_BYTES.saturating_sub(OPERATOR_HEADROOM) {
        return Err(DataFusionError::ResourcesExhausted(format!(
            "the demo and its parsed tables need at least {} MiB, more than the {} MiB all demo \
             queries share; select fewer tables or columns",
            bytes >> 20,
            MEMORY_POOL_BYTES.saturating_sub(OPERATOR_HEADROOM) >> 20
        ))
        .into());
    }
    loop {
        match grow_leaving_headroom(tables, bytes) {
            Ok(()) => return Ok(()),
            Err(e) if started.elapsed() >= MEMORY_WAIT => return Err(e),
            Err(_) => tokio::time::sleep(MEMORY_RETRY).await,
        }
    }
}

/// Grow `tables` by `bytes` only if the pool keeps [`OPERATOR_HEADROOM`] free afterwards.
fn grow_leaving_headroom(tables: &MemoryReservation, bytes: usize) -> Result<()> {
    tables.try_grow(bytes)?;
    let available = pool_available();
    if available < OPERATOR_HEADROOM {
        tables.try_shrink(bytes)?;
        return Err(DataFusionError::ResourcesExhausted(format!(
            "demo tables need {} MiB more, but only {} MiB of the shared demo-query pool would stay \
             free for running queries",
            bytes >> 20,
            available >> 20
        ))
        .into());
    }
    Ok(())
}

/// Whether `e` is the memory pool refusing a reservation.
fn is_out_of_memory(e: &DemoError) -> bool {
    matches!(e, DemoError::DataFusion(df) if matches!(df.find_root(), DataFusionError::ResourcesExhausted(_)))
}

/// A query's result stream, holding the reservation for the parsed tables it reads (its plan
/// keeps them alive) until it is dropped.
struct ReservedStream {
    inner: SendableRecordBatchStream,
    _tables: Arc<MemoryReservation>,
}

impl Stream for ReservedStream {
    type Item = datafusion::error::Result<RecordBatch>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl RecordBatchStream for ReservedStream {
    fn schema(&self) -> SchemaRef {
        self.inner.schema()
    }
}

/// Runs CPU-bound haste parsing on a blocking thread, so a long demo does not stall the async
/// runtime; a panic on malformed demo bytes becomes an error instead of killing the job.
async fn off_runtime<T: Send + 'static>(
    parse: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(parse)
        .await
        .map_err(|e| DemoError::ParseTask(e.to_string()))?
}

/// User SQL may only read: DDL (`CREATE EXTERNAL TABLE` would reach the local file store), DML
/// (`COPY TO` writes files) and other statements (`SET`, ...) are rejected at planning time.
pub(crate) fn read_only_sql() -> SQLOptions {
    SQLOptions::new()
        .with_allow_ddl(false)
        .with_allow_dml(false)
        .with_allow_statements(false)
}

pub(crate) type Schemas = HashMap<Arc<str>, EntitySchema>;

/// The entity tables a query references, paired with the projection each needs — the shared front
/// half of every query pipeline once schemas have been discovered.
pub(crate) fn resolve_referenced(
    referenced: &HashSet<String>,
    entity_schemas: &Schemas,
) -> (Vec<EntitySchema>, Vec<EventType>) {
    let referenced_entities: Vec<EntitySchema> = referenced
        .iter()
        .filter_map(|name| entity_schemas.get(name.as_str()).cloned())
        .collect();

    let event_types: Vec<EventType> = EventType::all()
        .iter()
        .copied()
        .filter(|event_type| referenced.contains(event_type.table_name()))
        .collect();

    (referenced_entities, event_types)
}

/// Build the per-entity collection specs (full schema + chosen projection). Entities referenced in
/// SQL text but optimized away by the planner (no projection entry) are skipped — no columns are
/// parsed for them, though the caller still registers an empty table so the SQL resolves.
pub(crate) fn build_entity_specs(
    referenced_entities: &[EntitySchema],
    projections: &HashMap<Arc<str>, EntityProjection>,
) -> Vec<(EntitySchema, Option<Arc<[usize]>>)> {
    referenced_entities
        .iter()
        .filter_map(|schema| {
            let projection = match projections.get(schema.serializer_name.as_ref())? {
                EntityProjection::All => None,
                EntityProjection::Columns(cols) => Some(cols.iter().copied().collect()),
            };
            Some((schema.clone(), projection))
        })
        .collect()
}

/// The Arrow schema an entity table is registered with: the projected columns when the planner
/// pushed a projection, otherwise the full schema (so an optimized-away table still resolves).
pub(crate) fn projected_entity_schema(
    schema: &EntitySchema,
    projections: &HashMap<Arc<str>, EntityProjection>,
) -> Result<SchemaRef> {
    Ok(match projections.get(schema.serializer_name.as_ref()) {
        Some(EntityProjection::Columns(cols)) => Arc::new(
            schema
                .arrow_schema
                .project(&cols.iter().copied().collect::<Vec<_>>())?,
        ),
        Some(EntityProjection::All) | None => Arc::clone(&schema.arrow_schema),
    })
}

/// Plan the query against full-schema (empty) tables and read back the
/// column projection the optimizer pushed into each entity `TableScan`.
pub(crate) async fn discover_entity_projections(
    query: &str,
    entities: &[EntitySchema],
    event_types: &[EventType],
) -> Result<HashMap<Arc<str>, EntityProjection>> {
    let ctx = session_context(SessionConfig::new())?;
    // DataFusion normalizes unquoted identifiers to lowercase in the plan, so
    // key the lookup by the lowercased table name.
    let mut entity_keys: HashMap<String, Arc<str>> = HashMap::with_capacity(entities.len());
    for schema in entities {
        let table = MemTable::try_new(Arc::clone(&schema.arrow_schema), vec![vec![]])?;
        ctx.register_table(&*schema.serializer_name, Arc::new(table))?;
        entity_keys.insert(
            schema.serializer_name.to_ascii_lowercase(),
            Arc::clone(&schema.serializer_name),
        );
    }
    for event_type in event_types {
        let Some(arrow_schema) = event_schema(event_type.table_name()) else {
            continue;
        };
        let table = MemTable::try_new(arrow_schema, vec![vec![]])?;
        ctx.register_table(event_type.table_name(), Arc::new(table))?;
    }

    let mut out: HashMap<Arc<str>, EntityProjection> = HashMap::new();
    let logical = ctx.state().create_logical_plan(query).await?;
    read_only_sql().verify_plan(&logical)?;
    let optimized = ctx.state().optimize(&logical)?;
    optimized.apply(|node| {
        if let LogicalPlan::TableScan(scan) = node
            && let Some(key) = entity_keys.get(&scan.table_name.table().to_ascii_lowercase())
        {
            merge_projection(
                out.entry(Arc::clone(key)).or_default(),
                scan.projection.as_ref(),
            );
        }
        Ok(TreeNodeRecursion::Continue)
    })?;
    Ok(out)
}

/// Per-table collected batches, one `Vec` entry per parsed segment (in tick order).
#[derive(Default)]
struct CollectedTables {
    entities: HashMap<Arc<str>, Vec<RecordBatch>>,
    events: HashMap<&'static str, Vec<RecordBatch>>,
}

impl CollectedTables {
    fn memory_size(&self) -> usize {
        batches_size(self.entities.values().chain(self.events.values()).flatten())
    }
}

/// Parse the demo and collect the projected columns of every referenced table, counting each parsed
/// segment against `budget` so a query whose tables outgrow the pool stops parsing.
///
/// The demo is split into one segment per full packet — each full packet is a complete state
/// snapshot, so a segment can be parsed independently — and the segments are parsed in parallel on
/// [`PARSE_POOL`], which load-balances them across idle workers. Each segment's output batches are
/// concatenated in tick (segment) order, which reproduces a single end-to-end parse exactly.
fn parse_and_collect<D: BuildStream>(
    demo_bytes: &Bytes,
    entity_specs: &[(EntitySchema, Option<Arc<[usize]>>)],
    event_types: &[EventType],
    budget: &TableBudget<'_>,
) -> Result<CollectedTables> {
    if entity_specs.is_empty() && event_types.is_empty() {
        return Ok(CollectedTables::default());
    }

    // Event-only queries decode no entities (see `CollectingVisitor::decode_entities`), which
    // leaves little work per packet: one sequential pass costs less CPU than segments, which each
    // also handle the sign-on and their full packet (measured on a 250 MB demo: 0.11 s vs 0.28 s
    // CPU, at 0.11 s vs 0.05 s wall).
    if entity_specs.is_empty() {
        let visitor = CollectingVisitor::new(entity_specs, event_types)?;
        let mut parser = sync_parser::<D, _>(demo_bytes.clone(), visitor)?;
        // Mirrors the segmented path: parse errors (e.g. a truncated tail) are tolerated and
        // whatever was collected so far is kept.
        if let Err(e) = parser.run_to_end() {
            debug!("Demo parse ended early: {e}");
        }
        let segment = parser.into_visitor().finish()?;
        budget.reserve(&segment)?;
        let mut collected = CollectedTables::default();
        for (name, batch) in segment.events {
            if batch.num_rows() > 0 {
                collected.events.entry(name).or_default().push(batch);
            }
        }
        return Ok(collected);
    }

    let full_packets = index_full_packets::<D>(demo_bytes.clone())?;
    let num_full_packets = full_packets.len();
    // Serializers and entity classes are the same for every segment: parse them once and share
    // them, instead of every segment parser re-parsing the send tables.
    let shared_state = parse_shared_state::<D>(demo_bytes.clone())?;

    // One segment per full packet, parsed in parallel — rayon load-balances them across idle
    // workers and `into_par_iter` over the range keeps results in tick order. Segment `i` spans
    // full packet `i` up to full packet `i + 1`; segment 0 also covers the pre-first-full-packet
    // signon, and the final segment (`end == None`) runs to EOF. With no full packets there is a
    // single whole-demo segment.
    let num_segments = num_full_packets.max(1);
    let parse_pool = PARSE_POOL
        .as_ref()
        .map_err(|e| DemoError::ParseTask(format!("demo parse pool failed to build: {e}")))?;
    let collected: Vec<CollectedBatches> = parse_pool.install(|| {
        (0..num_segments)
            .into_par_iter()
            .map(|ordinal| -> Result<CollectedBatches> {
                let visitor = CollectingVisitor::new(entity_specs, event_types)?;
                let mut parser = sync_parser::<D, _>(demo_bytes.clone(), visitor)?;
                if let Some(shared_state) = &shared_state {
                    parser.set_shared_state(shared_state.clone());
                }
                // Mirrors the single-threaded path: parse errors (e.g. a truncated tail) are
                // tolerated and whatever was collected so far is kept.
                if let Err(e) = parser.run_full_packet_indexed(&full_packets, ordinal) {
                    debug!("Demo segment {ordinal} parse ended early: {e}");
                }
                let segment = parser.into_visitor().finish()?;
                budget.reserve(&segment)?;
                Ok(segment)
            })
            .collect::<Result<Vec<_>>>()
    })?;

    // Concatenate the per-segment batches in tick order.
    let mut entities: HashMap<Arc<str>, Vec<RecordBatch>> = HashMap::new();
    let mut events: HashMap<&'static str, Vec<RecordBatch>> = HashMap::new();
    for segment in collected {
        for (name, batch) in segment.entities {
            if batch.num_rows() > 0 {
                entities.entry(name).or_default().push(batch);
            }
        }
        for (name, batch) in segment.events {
            if batch.num_rows() > 0 {
                events.entry(name).or_default().push(batch);
            }
        }
    }

    Ok(CollectedTables { entities, events })
}

/// The pool reservation one parse grows as its segments finish.
struct TableBudget<'a> {
    /// Holds the demo bytes plus every table byte parsed so far (at least).
    tables: &'a MemoryReservation,
    /// Table bytes parsed so far, across the parallel segments.
    parsed: &'a AtomicUsize,
    demo_len: usize,
}

impl TableBudget<'_> {
    /// Count one parsed segment's batches; fails once the shared pool is full. Segments finish on
    /// several threads, so two may both grow for the same deficit; that only over-reserves until
    /// the reservation is resized to the final table size.
    fn reserve(&self, segment: &CollectedBatches) -> Result<()> {
        let bytes = batches_size(segment.entities.values().chain(segment.events.values()));
        let parsed = self
            .parsed
            .fetch_add(bytes, Ordering::Relaxed)
            .saturating_add(bytes);
        let deficit = parsed
            .saturating_add(self.demo_len)
            .saturating_sub(self.tables.size());
        if deficit > 0 {
            grow_leaving_headroom(self.tables, deficit)?;
        }
        Ok(())
    }
}

fn batches_size<'a>(batches: impl Iterator<Item = &'a RecordBatch>) -> usize {
    batches
        .map(RecordBatch::get_array_memory_size)
        .fold(0_usize, usize::saturating_add)
}

/// The set of columns a query needs from one entity table.
pub(crate) enum EntityProjection {
    /// At least one scan needs every column.
    All,
    /// The union of column indices needed across all scans.
    Columns(BTreeSet<usize>),
}

impl Default for EntityProjection {
    fn default() -> Self {
        Self::Columns(BTreeSet::new())
    }
}

fn merge_projection(slot: &mut EntityProjection, scan_projection: Option<&Vec<usize>>) {
    match scan_projection {
        // No projection pushed → the scan needs all columns.
        None => *slot = EntityProjection::All,
        Some(cols) => {
            if let EntityProjection::Columns(set) = slot {
                set.extend(cols.iter().copied());
            }
        }
    }
}

/// Wrap a table's collected batches (one per parsed segment, in tick order) in a
/// one-partition `MemTable`. Keeping the segments as separate batches in a single
/// partition preserves global tick order without copying them into one contiguous batch.
fn multi_batch_table(schema: SchemaRef, batches: Option<&Vec<RecordBatch>>) -> Result<MemTable> {
    let partition: Vec<RecordBatch> = batches.cloned().unwrap_or_default();
    Ok(MemTable::try_new(schema, vec![partition])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_only_sql_rejects_side_effects() {
        let ctx = session_context(SessionConfig::new()).unwrap();
        for sql in [
            "CREATE EXTERNAL TABLE t (a INT) STORED AS CSV LOCATION '/etc/passwd'",
            "CREATE TABLE t AS SELECT 1",
            "COPY (SELECT 1) TO '/tmp/demofusion-test.csv'",
            "SET datafusion.execution.batch_size = 1",
        ] {
            assert!(
                ctx.sql_with_options(sql, read_only_sql()).await.is_err(),
                "{sql}"
            );
        }
        ctx.sql_with_options("SELECT 1", read_only_sql())
            .await
            .unwrap();
    }
}
