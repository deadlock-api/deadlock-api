#![recursion_limit = "256"]
#![forbid(unsafe_code)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::disallowed_macros,
        clippy::disallowed_methods,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::panic_in_result_fn,
        clippy::print_stderr,
        clippy::print_stdout,
        clippy::string_slice,
        clippy::unreachable,
        clippy::unwrap_in_result,
        clippy::unwrap_used,
        reason = "tests may panic"
    )
)]
#![expect(
    clippy::unused_async_trait_impl,
    reason = "async-graphql's `Enum` derive emits async resolvers without `.await`"
)]

mod api_doc;
mod context;
mod error;
mod middleware;
pub mod routes;
mod services;
pub mod utils;

use core::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{Extensions, HeaderMap, HeaderValue, StatusCode, Version, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use axum_prometheus::PrometheusMetricLayer;
pub use error::*;
use tower::Layer as _;
use tower::limit::GlobalConcurrencyLimitLayer;
use tower_http::compression::predicate::NotForContentType;
use tower_http::compression::{
    CompressionLayer, CompressionLevel, DefaultPredicate, Predicate as _,
};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::normalize_path::{NormalizePath, NormalizePathLayer};
use tower_http::trace::TraceLayer;
use tracing::debug;
pub use utils::observability::ConsoleFields;
use utoipa::OpenApi as _;
use utoipa_axum::router::OpenApiRouter;
use utoipa_scalar::{Scalar, Servable as _};

use crate::api_doc::ApiDoc;
use crate::context::AppState;
use crate::middleware::api_key::write_api_key_to_header;
use crate::middleware::api_watch::api_watch;
use crate::middleware::banned_sites::reject_banned_sites;
use crate::middleware::cache::CacheControlLayer;
use crate::middleware::cache_bust::reject_cache_busts;
use crate::middleware::ch_caller::scope_ch_caller;
use crate::middleware::ch_cost::ch_cost_headers;
use crate::middleware::cors;
use crate::middleware::etag::conditional_get;
use crate::middleware::feature_flags::feature_flags;
use crate::middleware::live_requests::live_requests;
use crate::middleware::request_id::request_id;
use crate::middleware::retry_after_block::retry_after_block;
use crate::middleware::track_requests::track_requests;
use crate::services::patreon::verification_job::PatreonVerificationJob;
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::utils::observability;
use crate::utils::request::parse_api_key_str;

const DEFAULT_CACHE_TIME: u64 = 2 * 60; // Cloudflare Free Tier Minimal Cache Time
const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;

pub static SHUTTING_DOWN: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Cancelled the moment a shutdown signal arrives, so long-lived streams (live SSE) can end
/// immediately instead of keeping the connection open until the container is force-killed.
pub static SHUTDOWN_TOKEN: std::sync::LazyLock<tokio_util::sync::CancellationToken> =
    std::sync::LazyLock::new(tokio_util::sync::CancellationToken::new);

/// Cancelled by [`shutdown_background_tasks`] once the server has stopped serving requests, so
/// insert batchers run their final flush and exit. Separate from [`SHUTDOWN_TOKEN`],
/// which fires before the drain while requests (and their log rows) are still arriving.
pub(crate) static BACKGROUND_SHUTDOWN: std::sync::LazyLock<tokio_util::sync::CancellationToken> =
    std::sync::LazyLock::new(tokio_util::sync::CancellationToken::new);

/// Background tasks that must finish (final flushes) before the process exits.
pub(crate) static BACKGROUND_TASKS: std::sync::LazyLock<tokio_util::task::TaskTracker> =
    std::sync::LazyLock::new(tokio_util::task::TaskTracker::new);

/// Signals background tasks to stop and waits up to `timeout` for their final flushes.
/// Call after the server stopped serving requests.
pub async fn shutdown_background_tasks(timeout: Duration) {
    BACKGROUND_SHUTDOWN.cancel();
    BACKGROUND_TASKS.close();
    if tokio::time::timeout(timeout, BACKGROUND_TASKS.wait())
        .await
        .is_err()
    {
        tracing::warn!("Background tasks did not finish within {timeout:?}, exiting anyway");
    }
}

const ROBOTS_TXT: &str = include_str!("../public/robots.txt");

/// Marks every non-2xx response `no-store`, overriding any `Cache-Control` set further in
/// (including by [`CacheControlLayer`]). Applied outside of every other layer that can
/// produce an error response. A 304 keeps its headers: they renew the cached copy it confirms.
async fn no_store_on_error(req: Request, next: Next) -> Response {
    let mut response = next.run(req).await;
    let status = response.status();
    if !status.is_success() && status != StatusCode::NOT_MODIFIED {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// `Cache-Control` of the 404 for a path no route matches. Only a deploy can change that
/// answer, so Cloudflare may keep it (removed routes still get millions of requests a day);
/// one hour bounds how long a route added by a deploy can stay hidden behind a cached 404.
const UNKNOWN_ROUTE_CACHE_CONTROL: &str = "public, max-age=3600";

/// Router fallback, set after every layer so it skips them: unknown paths stay out of the
/// request logs, and `no_store_on_error` doesn't mark the response `no-store`.
async fn unknown_route() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        [(header::CACHE_CONTROL, UNKNOWN_ROUTE_CACHE_CONTROL)],
    )
}

async fn favicon() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/x-icon")],
        include_bytes!("../public/favicon.ico"),
    )
}

/// Marks a response (as an extension) whose body is a compressed file already, so compressing it
/// again would only cost CPU.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Precompressed;

fn not_precompressed(_: StatusCode, _: Version, _: &HeaderMap, extensions: &Extensions) -> bool {
    extensions.get::<Precompressed>().is_none()
}

pub async fn router(port: u16) -> Result<NormalizePath<Router>, StartupError> {
    debug!("Loading application state");
    let state = AppState::from_env().await?;
    debug!("Application state loaded");

    // Start the daily Patreon verification job for token refresh and membership sync
    if !cfg!(debug_assertions) {
        let patreon_verification_job = std::sync::Arc::new(PatreonVerificationJob::new(&state));
        patreon_verification_job.start_background_verification();
    }

    let (mut metrics_layer, metric_handle) = PrometheusMetricLayer::pair();
    metrics_layer.enable_response_body_size();

    let infra = OpenApiRouter::new()
        // Redirect root to /docs
        .route("/", get(|| async { Redirect::to("/docs") }))
        // Serve favicon
        .route("/favicon.ico", get(favicon))
        // Prometheus metrics route
        .route(
            "/metrics",
            get(
                |rk: RateLimitKey, State(state): State<AppState>| async move {
                    let internal_key = parse_api_key_str(&state.config.internal_api_key);
                    if rk.api_key.is_none() || rk.api_key != internal_key {
                        return Err(APIError::status_msg(
                            StatusCode::FORBIDDEN,
                            "API key is required for this endpoint",
                        ));
                    }
                    Ok((
                        [(header::CACHE_CONTROL, "no-cache")],
                        metric_handle.render(),
                    ))
                },
            ),
        )
        // robots.txt
        .route("/robots.txt", get(async || ROBOTS_TXT))
        .layer(cors::public());

    let (router, mut api) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .merge(infra)
        // Add application routes
        .merge(routes::router(&state))
        .layer(metrics_layer)
        .layer(
            CacheControlLayer::new(Duration::from_secs(DEFAULT_CACHE_TIME))
                .with_stale_while_revalidate(Duration::from_secs(DEFAULT_CACHE_TIME)),
        )
        // Outside every Cache-Control layer (it only tags public responses) and inside request
        // tracking, so request logs and the live map record its 304s.
        .layer(from_fn(conditional_get))
        // Add Middlewares
        .layer(from_fn_with_state(state.clone(), feature_flags))
        .layer(from_fn(reject_cache_busts))
        .layer(from_fn_with_state(state.clone(), scope_ch_caller))
        .layer(from_fn(ch_cost_headers))
        // Inside request tracking, so request logs and the live map record its 429s.
        .layer(from_fn_with_state(state.clone(), retry_after_block))
        // Inside request tracking, so request logs record its 403s; outside everything that
        // queries ClickHouse.
        .layer(from_fn(reject_banned_sites))
        // Inside request tracking, so request logs record its 403s; outside every rate limit, so
        // it sees what they charge.
        .layer(from_fn_with_state(state.clone(), api_watch))
        .layer(from_fn_with_state(state.clone(), track_requests))
        .layer(from_fn_with_state(state.clone(), live_requests))
        // Level 1: Cloudflare always asks for brotli, and tower-http's default brotli quality 4
        // zero-fills ~16 MiB of hash tables per large body, about half the API's CPU. Quality 1
        // costs ~3x less CPU for ~15% bigger metadata and match-history bodies.
        .layer(
            CompressionLayer::new()
                .quality(CompressionLevel::Precise(1))
                .compress_when(
                    DefaultPredicate::new()
                        .and(NotForContentType::new("text/event-stream"))
                        .and(not_precompressed),
                ),
        )
        // Both limits: `RequestBodyLimitLayer` caps streamed bodies, while the `Json`/`Bytes`
        // extractors apply their own 2 MiB default unless `DefaultBodyLimit` raises it.
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        // Global: `Router::layer` builds the layer once per route, and a plain
        // `ConcurrencyLimitLayer` would give every route its own semaphore.
        .layer(GlobalConcurrencyLimitLayer::new(1000))
        .layer(from_fn(no_store_on_error))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(observability::make_request_span)
                .on_response(observability::on_response)
                .on_failure(observability::on_failure),
        )
        // Outermost: normalize `?api_key=` / `Bearer` into `X-API-Key` before anything (the
        // request span, request tracking, rate limiting) reads the key.
        .layer(from_fn(write_api_key_to_header))
        // Outside the request span and request tracking, which both read the request id.
        .layer(from_fn(request_id))
        .split_for_parts();

    let server_url = if cfg!(debug_assertions) {
        &format!("http://localhost:{port}")
    } else {
        "https://api.deadlock-api.com"
    };
    api.servers = Some(vec![utoipa::openapi::Server::new(server_url)]);
    api_doc::fill_missing_response_descriptions(&mut api);
    state.feature_flags.register_routes(&api).await;

    let mut spec = serde_json::to_value(&api)?;
    api_doc::normalize_integer_formats(&mut spec);
    let docs = Router::new()
        .merge(Scalar::with_url("/docs", spec.clone()).custom_html(api_doc::SCALAR_HTML))
        .route("/openapi.json", get(|| async { Json(spec) }))
        .layer(cors::public());
    let router = router.with_state(state).merge(docs).fallback(unknown_route);
    Ok(NormalizePathLayer::trim_trailing_slash().layer(router))
}

#[cfg(test)]
mod tests {
    use axum::Extension;
    use axum::body::Body;
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn precompressed_bodies_are_not_compressed_again() {
        let body = "a".repeat(1000);
        let (plain, file) = (body.clone(), body);
        let app = Router::new()
            .route("/plain", get(|| async { plain }))
            .route("/file", get(|| async { (Extension(Precompressed), file) }))
            .layer(
                CompressionLayer::new()
                    .compress_when(DefaultPredicate::new().and(not_precompressed)),
            );
        for (uri, encoding) in [("/plain", Some("br")), ("/file", None)] {
            let request = Request::builder()
                .uri(uri)
                .header(header::ACCEPT_ENCODING, "gzip, br")
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let actual = response.headers().get(header::CONTENT_ENCODING);
            assert_eq!(actual.map(|v| v.to_str().unwrap()), encoding, "{uri}");
        }
    }

    /// Nested routers inherit the fallback, and layers added before it don't wrap it.
    #[tokio::test]
    async fn unknown_route_is_cacheable_404() {
        let nested = Router::new()
            .route("/known", get(|| async { "ok" }))
            .route(
                "/missing",
                get(|| async {
                    (
                        StatusCode::NOT_FOUND,
                        [(header::CACHE_CONTROL, "public, max-age=600")],
                    )
                }),
            )
            .layer(from_fn(no_store_on_error));
        let app = Router::new()
            .nest("/v1/players", nested)
            .layer(from_fn(no_store_on_error))
            .fallback(unknown_route);

        for (uri, cache_control) in [
            (
                "/v1/players/1/rank-predict/image",
                UNKNOWN_ROUTE_CACHE_CONTROL,
            ),
            ("/v1/nope", UNKNOWN_ROUTE_CACHE_CONTROL),
            ("/nope", UNKNOWN_ROUTE_CACHE_CONTROL),
            // A handler's 404 (e.g. metadata not ingested yet) can turn 200 minutes later.
            ("/v1/players/missing", "no-store"),
        ] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                cache_control,
                "{uri}"
            );
        }
    }
}
