//! In-process job queue + background worker for demo query extraction.
//!
//! Single instance: a bounded `mpsc` channel feeds a dispatcher that runs jobs under
//! a small `Semaphore` (these jobs parse on a shared rayon pool and hold the whole
//! demo in memory). Job status lives in Redis; the result artifact is uploaded to the
//! public `demo-extracts` R2 bucket.

use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;
use std::sync::Arc;
use std::time::Instant;

use object_store::aws::AmazonS3;
use object_store::path::Path;
use object_store::{ObjectStoreExt as _, WriteMultipart};
use redis::aio::ConnectionManager;
use reqwest::StatusCode;
use tokio::sync::{Semaphore, mpsc};
use tracing::{error, info, warn};

use super::cost::{JobCost, charge_finished};
use super::format::{ArtifactStream, for_query, map_demofusion_err};
use super::job::{JobRecord, JobStatus, store as store_job};
use super::{OutputFormat, download, format};
use crate::error::{APIError, APIResult};
use crate::services::client_slots::ClientSlot;
use crate::services::rate_limiter::RateLimitClient;
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::utils::valve_replay::is_zstd;

/// Max jobs waiting in the channel before submits get a 429.
const MAX_QUEUE_DEPTH: usize = 128;
/// Concurrent jobs. Each one holds the full demo in memory (~240 MB bzip2 + ~390 MB decompressed
/// at the median) and its parsed tables (~2.7 GB for a whole-match query over pawns, controllers,
/// NPCs and events), so keep this small. Jobs are download-bound (~10 s of a ~13 s job is the
/// download from Valve, the parse ~0.8 s) and parse on the fixed-size demo parse pool, so extra
/// slots overlap downloads without raising peak parse CPU. Bursts fill the host's 1 Gbit/s link
/// with ~4 downloads at once. Was 6 until 2026-12-01, when five concurrent whole-match queries
/// OOM-killed the busy replica; demofusion's memory pool now also bounds the parsed tables.
pub(super) const MAX_CONCURRENT: usize = 4;
/// Wall-time budget for one job, download through upload, so a pathological query cannot hold
/// one of the [`MAX_CONCURRENT`] slots indefinitely. Real jobs finish in under 5 minutes (p99
/// ~1 min; the slowest are a 4 min download or a 2 min query).
const JOB_TIMEOUT: Duration = Duration::from_mins(10);
/// Rough per-job duration used purely for the status endpoint's wait estimate.
pub(super) const AVG_JOB_SECONDS: u64 = 13;
/// Multipart part size. A whole-artifact `put` cannot finish inside the `object_store`
/// 30s request timeout once an extract reaches a few hundred MB (NDJSON routinely does),
/// so parts are sized to upload well inside that budget and to be retried individually.
const UPLOAD_CHUNK_SIZE: usize = 16 * 1024 * 1024;
/// Parts in flight per job. Jobs already run [`MAX_CONCURRENT`]-wide, so keep this low.
const UPLOAD_CONCURRENCY: usize = 4;

pub(crate) struct QueryJob {
    pub(crate) job_id: String,
    pub(crate) match_id: u64,
    pub(crate) demo_url: String,
    /// Run in order over one parse of the demo; each uploads its own artifact.
    pub(crate) queries: Vec<String>,
    pub(crate) format: OutputFormat,
    /// Who submitted the job: charged its cost once it has finished, and logged with it.
    pub(crate) rate_limit_key: RateLimitKey,
    /// One of the submitter's job slots, given back when the job is dropped after it was charged.
    pub(crate) _slot: ClientSlot,
    /// The submit's request id (joins `request_logs`).
    pub(crate) request_id: Option<String>,
    pub(crate) enqueued_at: i64,
    /// Set by [`QuerySlot::send`].
    pub(crate) queue_ticket: u64,
}

#[derive(Clone)]
pub(crate) struct DemoQueryQueue {
    tx: mpsc::Sender<QueryJob>,
    ticket: Arc<AtomicU64>,
    completed: Arc<AtomicU64>,
}

impl DemoQueryQueue {
    pub(crate) fn spawn(
        redis: ConnectionManager,
        r2: AmazonS3,
        rate_limit_client: RateLimitClient,
        public_url: &str,
    ) -> Self {
        let (tx, mut rx) = mpsc::channel::<QueryJob>(MAX_QUEUE_DEPTH);
        let completed = Arc::new(AtomicU64::new(0));
        let public_url = Arc::<str>::from(public_url.trim_end_matches('/'));

        let completed_worker = Arc::clone(&completed);
        tokio::spawn(async move {
            let sem = Arc::new(Semaphore::new(MAX_CONCURRENT));
            while let Some(job) = rx.recv().await {
                if crate::SHUTTING_DOWN.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(permit) = Arc::clone(&sem).acquire_owned().await else {
                    break;
                };
                let redis = redis.clone();
                let r2 = r2.clone();
                let rate_limit_client = rate_limit_client.clone();
                let public_url = Arc::clone(&public_url);
                let completed = Arc::clone(&completed_worker);
                tokio::spawn(async move {
                    let _permit = permit;
                    run_job(redis, &r2, &rate_limit_client, &public_url, job).await;
                    completed.fetch_add(1, Ordering::Relaxed);
                });
            }
        });

        Self {
            tx,
            ticket: Arc::new(AtomicU64::new(0)),
            completed,
        }
    }

    /// Reserve a queue slot, returning `None` when the queue is full. The caller must
    /// persist the `queued` job record (using [`QuerySlot::ticket`]) *before* calling
    /// [`QuerySlot::send`], so the record always exists before the worker can see the job.
    pub(crate) fn reserve(&self) -> Option<QuerySlot> {
        let permit = self.tx.clone().try_reserve_owned().ok()?;
        let ticket = self.ticket.fetch_add(1, Ordering::Relaxed);
        Some(QuerySlot { permit, ticket })
    }

    /// Number of jobs that have finished processing, for wait estimation.
    pub(crate) fn completed(&self) -> u64 {
        self.completed.load(Ordering::Relaxed)
    }
}

/// A reserved queue slot. Holds capacity so the `queued` record can be written before
/// the job is released to the worker.
pub(crate) struct QuerySlot {
    permit: mpsc::OwnedPermit<QueryJob>,
    pub(crate) ticket: u64,
}

impl QuerySlot {
    pub(crate) fn send(self, mut job: QueryJob) {
        job.queue_ticket = self.ticket;
        self.permit.send(job);
    }
}

async fn run_job(
    mut redis: ConnectionManager,
    r2: &AmazonS3,
    rate_limit_client: &RateLimitClient,
    public_url: &str,
    job: QueryJob,
) {
    info!(
        job_id = %job.job_id,
        match_id = job.match_id,
        format = job.format.extension(),
        api_key = job.rate_limit_key.api_key.map(tracing::field::display),
        client = %job.rate_limit_key.client(),
        request_id = job.request_id.as_deref(),
        query_count = job.queries.len(),
        query = %job.queries.join("\n;\n"),
        "Running demo query job"
    );

    let running_since = chrono::Utc::now().timestamp();
    let mut record = JobRecord {
        status: JobStatus::Running,
        match_id: job.match_id,
        format: job.format,
        queue_ticket: job.queue_ticket,
        enqueued_at: job.enqueued_at,
        running_since: Some(running_since),
        completed_at: None,
        result_url: None,
        result_urls: Vec::new(),
        error: None,
        cost_units: None,
    };
    if let Err(e) = store_job(&mut redis, &job.job_id, &record).await {
        error!("Failed to mark demo query job {} running: {e}", job.job_id);
        return;
    }

    let started = Instant::now();
    let mut timings = PhaseTimings::default();
    let outcome = tokio::time::timeout(JOB_TIMEOUT, process(r2, public_url, &job, &mut timings))
        .await
        .unwrap_or_else(|_| {
            Err(APIError::status_msg(
                StatusCode::REQUEST_TIMEOUT,
                format!(
                    "Demo query job timed out after {} s (during {})",
                    JOB_TIMEOUT.as_secs(),
                    timings.phase
                ),
            ))
        });
    match outcome {
        Ok(result_urls) => {
            record.status = JobStatus::Done;
            if let [result_url] = result_urls.as_slice() {
                record.result_url = Some(result_url.clone());
            }
            record.result_urls = result_urls;
        }
        Err(e) => {
            record.status = JobStatus::Failed;
            record.error = Some(e.to_string());
        }
    }

    let completed_at = chrono::Utc::now().timestamp();
    record.completed_at = Some(completed_at);
    let cost = JobCost::of(&timings);
    record.cost_units = Some(cost.charged_units().get());
    log_finished(
        &job,
        &record,
        &timings,
        &cost,
        running_since,
        completed_at,
        started,
    );
    // Charged before the record says the job finished, so a client that resubmits as soon as it
    // sees the result is held to the cost.
    charge_finished(rate_limit_client, &job.rate_limit_key, &cost).await;

    if let Err(e) = store_job(&mut redis, &job.job_id, &record).await {
        error!("Failed to store demo query job {} result: {e}", job.job_id);
    }
}

/// Log one finished job: who submitted it, what it cost per phase, and how it ended.
fn log_finished(
    job: &QueryJob,
    record: &JobRecord,
    timings: &PhaseTimings,
    cost: &JobCost,
    running_since: i64,
    completed_at: i64,
    started: Instant,
) {
    info!(
        job_id = %job.job_id,
        match_id = job.match_id,
        format = job.format.extension(),
        api_key = job.rate_limit_key.api_key.map(tracing::field::display),
        client = %job.rate_limit_key.client(),
        request_id = job.request_id.as_deref(),
        query_count = job.queries.len(),
        status = ?record.status,
        duration_secs = completed_at.saturating_sub(running_since),
        duration_ms = millis(started),
        queue_wait_secs = running_since.saturating_sub(job.enqueued_at),
        phase = timings.phase,
        download_ms = timings.download_ms,
        compressed_bytes = timings.compressed_bytes,
        demo_compression = timings.demo_compression,
        decompress_ms = timings.decompress_ms,
        demo_bytes = timings.demo_bytes,
        parse_ms = timings.parse_ms,
        plan_ms = timings.parse_stats.plan_ms,
        parse_wall_ms = timings.parse_stats.parse_ms,
        parse_thread_ms = timings.parse_stats.parse_thread_ms,
        memory_wait_ms = timings.parse_stats.memory_wait_ms,
        parse_attempts = timings.parse_stats.attempts,
        entity_tables = timings.parse_stats.entity_tables,
        event_tables = timings.parse_stats.event_tables,
        entity_columns = timings.parse_stats.entity_columns,
        table_rows = timings.parse_stats.table_rows,
        table_bytes = timings.parse_stats.table_bytes,
        peak_parsed_bytes = timings.parse_stats.peak_parsed_bytes,
        query_ms = timings.query_ms,
        result_rows = timings.result_rows,
        upload_wait_ms = timings.upload_wait_ms,
        upload_tail_ms = timings.upload_tail_ms,
        artifact_bytes = timings.artifact_bytes,
        upload_parts = timings.upload_parts,
        cost_units = round3(cost.units()),
        charged_units = cost.charged_units().get(),
        cost_capacity_s = round3(cost.capacity_seconds()),
        cost_link_in_s = round3(cost.link_in),
        cost_link_out_s = round3(cost.link_out),
        cost_cpu_s = round3(cost.cpu),
        cost_mem_s = round3(cost.mem),
        error = record.error.as_deref(),
        "Finished demo query job"
    );
}

/// Rounded to 3 decimals, so the logged cost stays readable.
fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// Per-phase wall time and sizes of one job, logged on `Finished demo query job` so job
/// duration can be broken down from the logs. Serialization and upload overlap, so
/// `query_ms` includes any time the pipeline was throttled by the upload (`upload_wait_ms`),
/// and only `upload_tail_ms` is upload time spent after the last chunk was produced.
#[derive(Default)]
pub(super) struct PhaseTimings {
    /// Phase the job was in when it ended; for a failed job, the phase that failed.
    pub(super) phase: &'static str,
    pub(super) download_ms: u64,
    pub(super) compressed_bytes: u64,
    pub(super) demo_compression: &'static str,
    pub(super) decompress_ms: u64,
    pub(super) demo_bytes: u64,
    /// Schema discovery, query projection planning and the full demo parse (`demofusion::parse`).
    pub(super) parse_ms: u64,
    /// The parse's breakdown and cost (thread time, parsed table size, memory-pool wait), also
    /// for a parse that failed.
    pub(super) parse_stats: demofusion::ParseStats,
    /// SQL execution and serialization of every query, until each one's last artifact chunk is
    /// produced.
    pub(super) query_ms: u64,
    /// Time spent blocked waiting for in-flight upload parts to drain.
    pub(super) upload_wait_ms: u64,
    /// Completing the multipart uploads after their last chunk.
    pub(super) upload_tail_ms: u64,
    /// Result rows, summed over the queries.
    pub(super) result_rows: u64,
    pub(super) artifact_bytes: u64,
    pub(super) upload_parts: u64,
}

/// Abort a failed upload; the job already reports the error that caused it, so a failing
/// abort is only logged.
async fn abort_upload(writer: WriteMultipart) {
    if let Err(e) = writer.abort().await {
        warn!("Failed to abort demo query artifact upload: {e}");
    }
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Run the job and return the public URL of each query's artifact, in query order.
async fn process(
    r2: &AmazonS3,
    public_url: &str,
    job: &QueryJob,
    timings: &mut PhaseTimings,
) -> APIResult<Vec<String>> {
    timings.phase = "download";
    let t = Instant::now();
    let compressed = download::download_demo(&job.demo_url).await?;
    timings.download_ms = millis(t);
    timings.compressed_bytes = compressed.len() as u64;
    timings.demo_compression = if is_zstd(&compressed) {
        "zstd"
    } else {
        "bzip2"
    };

    timings.phase = "decompress";
    let t = Instant::now();
    let demo = format::decompress(compressed).await?;
    timings.decompress_ms = millis(t);
    timings.demo_bytes = demo.len() as u64;

    timings.phase = "parse";
    let t = Instant::now();
    let queries: Vec<&str> = job.queries.iter().map(String::as_str).collect();
    // The stats are filled in even when the parse fails: one that outgrew the memory pool is the
    // most expensive kind of job.
    let parsed = demofusion::parse(demo, &queries, &mut timings.parse_stats).await;
    timings.parse_ms = millis(t);
    let parsed = parsed.map_err(|e| map_demofusion_err(&e))?;

    // One at a time: the queries share the parsed tables, and running them side by side would
    // only stack their operators' memory in the shared pool.
    let total = queries.len();
    let mut result_urls = Vec::with_capacity(total);
    for (index, query) in queries.into_iter().enumerate() {
        let object_key = object_key(&job.job_id, index, total, job.format);
        run_query(r2, &parsed, job, index, query, &object_key, timings)
            .await
            .map_err(|e| for_query(e, index, total))?;
        result_urls.push(format!("{public_url}/{object_key}"));
    }

    timings.phase = "done";
    Ok(result_urls)
}

/// R2 key of one query's artifact. A single-query job keeps its unsuffixed key.
fn object_key(job_id: &str, index: usize, total: usize, format: OutputFormat) -> String {
    let extension = format.object_extension();
    if total <= 1 {
        format!("{job_id}.{extension}")
    } else {
        format!("{job_id}-{index}.{extension}")
    }
}

/// Run one of the job's queries and upload its artifact, logging what the query cost on its own.
async fn run_query(
    r2: &AmazonS3,
    parsed: &demofusion::ParsedDemo,
    job: &QueryJob,
    index: usize,
    query: &str,
    object_key: &str,
    timings: &mut PhaseTimings,
) -> APIResult<()> {
    let before = (
        timings.query_ms,
        timings.upload_tail_ms,
        timings.result_rows,
        timings.artifact_bytes,
    );
    let started = Instant::now();
    let outcome = run_query_inner(r2, parsed, query, object_key, job.format, timings).await;
    info!(
        job_id = %job.job_id,
        match_id = job.match_id,
        format = job.format.extension(),
        api_key = job.rate_limit_key.api_key.map(tracing::field::display),
        client = %job.rate_limit_key.client(),
        request_id = job.request_id.as_deref(),
        query_index = index,
        ok = outcome.is_ok(),
        phase = timings.phase,
        duration_ms = millis(started),
        query_ms = timings.query_ms.saturating_sub(before.0),
        upload_tail_ms = timings.upload_tail_ms.saturating_sub(before.1),
        result_rows = timings.result_rows.saturating_sub(before.2),
        artifact_bytes = timings.artifact_bytes.saturating_sub(before.3),
        query = %query,
        "Finished demo query"
    );
    outcome
}

async fn run_query_inner(
    r2: &AmazonS3,
    parsed: &demofusion::ParsedDemo,
    query: &str,
    object_key: &str,
    format: OutputFormat,
    timings: &mut PhaseTimings,
) -> APIResult<()> {
    timings.phase = "query";
    let started = Instant::now();
    let stream = parsed
        .query(query)
        .await
        .map_err(|e| map_demofusion_err(&e))?;
    timings.query_ms = timings.query_ms.saturating_add(millis(started));
    let artifact = format::stream_artifact(stream, format, UPLOAD_CHUNK_SIZE);
    upload(r2, object_key, artifact, timings).await
}

/// Upload the artifact as a multipart as it is serialized, applying backpressure so at most
/// [`UPLOAD_CONCURRENCY`] parts are in flight. On failure the multipart is aborted so R2
/// does not retain orphaned parts.
async fn upload(
    r2: &AmazonS3,
    object_key: &str,
    mut artifact: ArtifactStream,
    timings: &mut PhaseTimings,
) -> APIResult<()> {
    timings.phase = "query";
    let started = Instant::now();
    let upload = r2.put_multipart(&Path::from(object_key)).await?;
    let mut writer = WriteMultipart::new_with_chunk_size(upload, UPLOAD_CHUNK_SIZE);

    while let Some(chunk) = artifact.chunks.recv().await {
        let t = Instant::now();
        if let Err(e) = writer.wait_for_capacity(UPLOAD_CONCURRENCY).await {
            timings.phase = "upload";
            abort_upload(writer).await;
            return Err(e.into());
        }
        timings.upload_wait_ms = timings.upload_wait_ms.saturating_add(millis(t));
        timings.artifact_bytes = timings.artifact_bytes.saturating_add(chunk.len() as u64);
        timings.upload_parts = timings.upload_parts.saturating_add(1);
        writer.put(chunk);
    }

    // The chunk channel also closes when the query or serializer fails partway through, which
    // would otherwise commit a truncated artifact as if it were complete.
    match artifact.finish().await {
        Ok(rows) => timings.result_rows = timings.result_rows.saturating_add(rows),
        Err(e) => {
            abort_upload(writer).await;
            return Err(e);
        }
    }
    timings.query_ms = timings.query_ms.saturating_add(millis(started));

    timings.phase = "upload";
    let t = Instant::now();
    writer.finish().await?;
    timings.upload_tail_ms = timings.upload_tail_ms.saturating_add(millis(t));
    Ok(())
}
