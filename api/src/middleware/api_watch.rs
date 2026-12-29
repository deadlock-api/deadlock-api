use core::net::IpAddr;

use api_watcher::{Ban, Event, SwarmKey};
use axum::extract::{MatchedPath, Request, State};
use axum::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse as _, Response};

use crate::context::AppState;
use crate::error::APIError;
use crate::services::api_watcher::{KEY_MODE, collect_charges, now_ms, request_keys};
use crate::services::api_watcher_bursts;
use crate::services::ch_cost::ChCost;
use crate::services::feature_flags::API_WATCHER_BANS;
use crate::utils::request::{parse_api_key, trusted_client_ip};

/// Routes the watcher ignores: the MCP server's callers are AI assistants whose shared egress
/// carries many users (user decision, 2026-12-15).
const IGNORED_PREFIXES: &[&str] = &["/v1/mcp"];

/// Shows every request to the API watcher (`services::api_watcher`) with what it was charged,
/// and how long its `ClickHouse` queries ran, and turns away requests without an API key that
/// fall under one of its bans.
pub(crate) async fn api_watch(
    State(state): State<AppState>,
    matched: Option<MatchedPath>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if IGNORED_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return next.run(request).await;
    }
    let headers = request.headers();
    let Some(ip) = trusted_client_ip(headers).and_then(|ip| ip.parse::<IpAddr>().ok()) else {
        return next.run(request).await;
    };
    let keyed = parse_api_key(headers).is_some();
    let route = matched
        .as_ref()
        .map_or_else(|| request.uri().path(), MatchedPath::as_str);
    let keys = request_keys(headers, request.method(), route, request.uri().query());
    let at_ms = now_ms();

    let banned = if keyed {
        None
    } else {
        state
            .api_watcher
            .banned(at_ms, ip, &SwarmKey::of(&keys, KEY_MODE))
            .map(|ban| (ban.until_ms, swarm_message(&ban, at_ms)))
            .or_else(|| {
                let ban = state.api_watcher.burst_banned(at_ms, ip, &keys)?;
                let minutes = minutes_left(ban.until_ms, at_ms);
                Some((ban.until_ms, api_watcher_bursts::message(&ban, minutes)))
            })
    };
    if let Some((until_ms, message)) = banned {
        let enforced = state.feature_flags.is_enabled(&API_WATCHER_BANS);
        metrics::counter!("api_watcher_banned_requests", "enforced" => if enforced { "true" } else { "false" })
            .increment(1);
        if enforced {
            state.api_watcher.observe(Event {
                at_ms,
                ip,
                keyed,
                keys,
                charges: Vec::new(),
                ch_ms: 0,
            });
            return banned_response(message, until_ms, at_ms);
        }
    }

    let (response, charges) = collect_charges(next.run(request)).await;
    let ch_ms = response
        .extensions()
        .get::<ChCost>()
        .map_or(0, |cost| cost.elapsed_ns.div_ceil(1_000_000));
    state.api_watcher.observe(Event {
        at_ms,
        ip,
        keyed,
        keys,
        charges,
        ch_ms,
    });
    response
}

const fn minutes_left(until_ms: u64, now_ms: u64) -> u64 {
    until_ms.saturating_sub(now_ms).div_ceil(60_000)
}

fn swarm_message(ban: &Ban, now_ms: u64) -> String {
    format!(
        "Requests like this one, without an API key, come from many addresses that together \
         used more than twice what one address may ({}). Such requests from these networks \
         are blocked for {} more minutes. Requests with an API key are never blocked by \
         this; ask for one on Discord (https://discord.gg/XMF9Xrgfqu).",
        ban.reason.bucket,
        minutes_left(ban.until_ms, now_ms)
    )
}

fn banned_response(message: String, until_ms: u64, now_ms: u64) -> Response {
    let seconds = until_ms.saturating_sub(now_ms).div_ceil(1000);
    let mut response = APIError::status_msg(StatusCode::FORBIDDEN, message).into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
        headers.insert(RETRY_AFTER, value);
    }
    // The CORS layers sit inside this one; without the header browsers hide the message.
    headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    response
}
