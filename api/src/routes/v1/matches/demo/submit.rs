use core::time::Duration;

use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::format::{for_query, map_demofusion_err};
use super::job::{self, JobRecord, JobStatus};
use super::schema::fetch_demo_schema;
use super::worker::QueryJob;
use super::{OutputFormat, job_id};
use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::middleware::request_id::RequestId;
use crate::routes::v1::matches::salts::{SteamFallback, fetch_match_salts};
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::services::rate_limiter::{Quota, RateLimit, Scope, describe};
use crate::utils::valve_replay::replay_file_url;

/// The global quota is sized by the host's 1 Gbit/s inbound link: each job downloads a ~240 MB
/// demo, and only ~60% of submits become jobs (the rest are deduplicated, invalid or have no
/// demo). 1200 submits/h is ~45 MB/s of downloads, on top of up to ~55 MB/s of other inbound
/// traffic in the busiest hours.
const RATE_LIMIT: RateLimit = RateLimit::new(
    "demo_query",
    &[
        Quota::new(Scope::Ip, 200, Duration::from_hours(1)),
        Quota::new(Scope::Key, 400, Duration::from_hours(1)),
        Quota::new(Scope::Global, 1200, Duration::from_hours(1)),
    ],
);

/// Queries one job may run over its single parse of the demo.
const MAX_QUERIES: usize = 16;

#[derive(Deserialize, ToSchema)]
pub(super) struct DemoQueryRequest {
    /// Match whose demo to query.
    match_id: u64,
    /// SQL query to run over the demo's entity/event tables (see `/demo/schema`). Set either
    /// this or `queries`.
    #[serde(default)]
    query: Option<String>,
    /// Several SQL queries to run over one parse of the demo, each producing its own result
    /// artifact (`result_urls`, in this order). Set either this or `query`.
    #[serde(default)]
    #[schema(max_items = 16)]
    queries: Vec<String>,
    /// Output format of the result artifact.
    #[serde(default)]
    format: OutputFormat,
}

#[derive(Serialize, ToSchema)]
pub(super) struct DemoQueryJobResponse {
    /// Stable id of the job; poll `/demo/query/{job_id}` for status and the result URL.
    job_id: String,
    status: JobStatus,
}

#[utoipa::path(
    post,
    path = "/query",
    request_body = DemoQueryRequest,
    responses(
        (status = ACCEPTED, body = DemoQueryJobResponse, description = "Job queued"),
        (status = OK, body = DemoQueryJobResponse, description = "Job already exists (deduplicated)"),
        (status = BAD_REQUEST, description = "Provided parameters are invalid, or the query does not plan against the demo's schema."),
        (status = NOT_FOUND, description = "No demo / salts available for the match"),
        (status = BAD_GATEWAY, description = "Valve's replay server failed to serve the demo"),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded or queue full"),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to queue the job")
    ),
    tags = ["Demo"],
    summary = "Demo Query",
    description = describe(
        "
Submit a SQL query, or several, against a match's demo file. The work (download + decompress + parse +
query) takes ~13s on average and up to about a minute, so this is asynchronous: the endpoint returns a `job_id` you poll via
`/demo/query/{job_id}`. Once done, the status response carries a public URL to each result
artifact (Parquet or NDJSON).

**Several queries over one demo:** send `queries` (up to 16) instead of `query`. The demo is
downloaded and parsed once, collecting the columns all of them need, and the queries run one after
another over those tables. Each produces its own artifact, listed in `result_urls` in submission
order. This is much cheaper than a job per query, and counts as one submission against the rate
limit. If any query fails, the whole job fails.

Each query is planned against the demo's schema (see `/demo/schema`) before the job is queued, so
an unknown table or column is rejected right away with a `400`.

Identical `(match_id, queries, format)` submissions are deduplicated and reuse a cached result.

**Joining controllers and pawns:** while a hero is dead, `CCitadelPlayerController.m_hPawn` points
at a `CCitadelObserverPawn`, not the hero's `CCitadelPlayerPawn`. Join controllers to hero pawns by
hero id or pawn entity index rather than through `m_hPawn`.

    ",
        RATE_LIMIT,
    )
)]
pub(super) async fn submit(
    rate_limit_key: RateLimitKey,
    request_id: Option<Extension<RequestId>>,
    steam: SteamFallback,
    State(state): State<AppState>,
    payload: Result<Json<DemoQueryRequest>, JsonRejection>,
) -> APIResult<impl IntoResponse> {
    let Json(req) = payload.map_err(|rejection| {
        APIError::status_msg(
            rejection.status(),
            format!("Invalid request body: {rejection}"),
        )
    })?;

    state
        .rate_limit_client
        .check(&rate_limit_key, RATE_LIMIT)
        .await?;

    let queries = match (req.query, req.queries) {
        (Some(query), queries) if queries.is_empty() => vec![query],
        (None, queries) if !queries.is_empty() => queries,
        _ => {
            return Err(APIError::status_msg(
                StatusCode::BAD_REQUEST,
                "Set exactly one of `query` or `queries`",
            ));
        }
    };
    if queries.len() > MAX_QUERIES {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            format!("At most {MAX_QUERIES} queries per job"),
        ));
    }

    let id = job_id(req.match_id, &queries, req.format);

    // Dedup / cache: a queued/running/done job short-circuits. A failed or abandoned job does
    // not: re-submitting the same triple re-runs it.
    if let Some(existing) = job::load(&mut state.redis_client.clone(), &id).await?
        && !existing.needs_rerun(chrono::Utc::now().timestamp())
    {
        return Ok((
            StatusCode::OK,
            Json(DemoQueryJobResponse {
                job_id: id,
                status: existing.status,
            }),
        ));
    }

    // Resolve salts here, while we hold the rate-limit key; the background worker cannot.
    let salts = fetch_match_salts(&state, &rate_limit_key, req.match_id, false, steam)
        .await?
        .salts;
    let (Some(cluster_id), Some(replay_salt)) = (salts.replay_group_id, salts.replay_salt) else {
        return Err(APIError::status_msg(
            StatusCode::NOT_FOUND,
            format!("No demo available for match {}", req.match_id),
        ));
    };
    let demo_url = replay_file_url(cluster_id, req.match_id, replay_salt, "dem");

    // Plan each query against the demo's schema, read from just the demo's prefix, so an
    // invalid query is rejected here instead of after the worker downloaded the whole demo.
    let tables = fetch_demo_schema(&demo_url).await?;
    for (index, query) in queries.iter().enumerate() {
        demofusion::validate(query, &tables)
            .await
            .map_err(|e| for_query(map_demofusion_err(&e), index, queries.len()))?;
    }

    let slot = state.demo_query_queue.reserve().ok_or_else(|| {
        APIError::status_msg(
            StatusCode::TOO_MANY_REQUESTS,
            "Demo query queue is full, retry later",
        )
    })?;

    let enqueued_at = chrono::Utc::now().timestamp();

    // Persist the queued record before releasing the job, so the worker never observes
    // a job whose record doesn't exist yet.
    let record = JobRecord {
        status: JobStatus::Queued,
        match_id: req.match_id,
        format: req.format,
        queue_ticket: slot.ticket,
        enqueued_at,
        running_since: None,
        completed_at: None,
        result_url: None,
        result_urls: Vec::new(),
        error: None,
    };
    job::store(&mut state.redis_client.clone(), &id, &record).await?;

    slot.send(QueryJob {
        job_id: id.clone(),
        match_id: req.match_id,
        demo_url,
        queries,
        format: req.format,
        api_key: rate_limit_key.api_key,
        client: rate_limit_key.client(),
        request_id: request_id.map(|Extension(id)| id.0),
        enqueued_at,
        queue_ticket: 0, // overwritten by QuerySlot::send
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(DemoQueryJobResponse {
            job_id: id,
            status: JobStatus::Queued,
        }),
    ))
}
