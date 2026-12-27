//! Bans clients whose data lake queries (`/v1/sql` and the MCP server's `execute_query`) keep
//! running into the query timeout.
//!
//! Such a query holds one of the few `DuckDB` slots, which both endpoints share, for the whole
//! timeout and returns nothing. A client (API key, else Cloudflare Worker, else IP) with
//! [`THRESHOLD`] timed-out queries within [`WINDOW`], on both endpoints together, can't run
//! queries on either for [`BAN`]. The other MCP tools and the table listings still work.
//!
//! State lives in Redis, shared by the replicas: the timeouts of a client are a sorted set
//! `sql-timeout:v1:timeouts:<client>` and a ban is the key `sql-timeout:v1:ban:<client>` with a
//! TTL. Lift a ban early with `DEL sql-timeout:v1:ban:<client>`. When Redis is unreachable
//! nobody is banned.

use core::time::Duration;
use std::sync::LazyLock;
use std::time::SystemTime;

use axum::http::StatusCode;
use axum::http::header::RETRY_AFTER;
use axum::response::{IntoResponse as _, Response};
use redis::aio::ConnectionManager;
use redis::{RedisError, Script};
use serde_json::json;
use tracing::{info, warn};
use uuid::Uuid;

use crate::error::{APIError, retry_after_secs};

/// How far back timeouts count.
const WINDOW: Duration = Duration::from_hours(1);

/// Timeouts within [`WINDOW`] that ban a client.
const THRESHOLD: u32 = 5;

/// How long a ban lasts.
const BAN: Duration = Duration::from_hours(1);

/// Namespaces the keys by their format; bump it when the script changes it.
const KEY_PREFIX: &str = "sql-timeout:v1:";

/// Counts distinct members in a window and bans at the threshold, as for the build probes.
static SCRIPT: LazyLock<Script> =
    LazyLock::new(|| Script::new(include_str!("build_probe_bans/record_miss.lua")));

fn ban_key(client: &str) -> String {
    format!("{KEY_PREFIX}ban:{client}")
}

fn timeouts_key(client: &str) -> String {
    format!("{KEY_PREFIX}timeouts:{client}")
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// The rest of `client`'s ban, if it is banned.
pub(crate) async fn ban_remaining(redis: &ConnectionManager, client: &str) -> Option<Duration> {
    let ttl_ms: Result<i64, RedisError> = redis::cmd("PTTL")
        .arg(ban_key(client))
        .query_async(&mut redis.clone())
        .await;
    match ttl_ms {
        // Negative: no ban.
        Ok(ms) => u64::try_from(ms)
            .ok()
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis),
        Err(e) => {
            warn!("Failed to check the SQL timeout ban of {client}, letting it pass: {e}");
            None
        }
    }
}

/// Records that a query of `client` timed out, and bans it once it has [`THRESHOLD`] of them
/// in [`WINDOW`].
pub(crate) async fn record_timeout(redis: &ConnectionManager, client: &str) {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let reply: Result<Vec<i64>, RedisError> = SCRIPT
        .key(timeouts_key(client))
        .key(ban_key(client))
        .arg(millis(now))
        .arg(millis(WINDOW))
        .arg(THRESHOLD)
        .arg(millis(BAN))
        // Every timeout counts, also of the same query.
        .arg(Uuid::new_v4().to_string())
        .invoke_async(&mut redis.clone())
        .await;
    match reply.as_deref() {
        Ok(&[timeouts, banned]) => {
            if banned == 1 {
                metrics::counter!("api_sql_timeout_bans").increment(1);
                info!(
                    "Banning {client} from SQL queries for {} min: {timeouts} timed out within {} \
                     min",
                    BAN.as_secs() / 60,
                    WINDOW.as_secs() / 60,
                );
            }
        }
        Ok(other) => warn!("SQL timeout script returned an unexpected reply: {other:?}"),
        Err(e) => warn!("Failed to record an SQL timeout of {client}: {e}"),
    }
}

/// What a banned client is told.
pub(crate) fn banned_message(remaining: Duration) -> String {
    format!(
        "Queries are blocked for this client for another {} seconds because {THRESHOLD} or more \
         of its queries timed out within {} minutes. Don't retry before then. Afterwards, filter \
         `match_player` on `match_id` or a short `start_time` range and select only the columns \
         you need. For heavy or recurring analysis download the Vortex dumps \
         (https://deadlock-api.com/data-dumps) or use the REST API \
         (https://api.deadlock-api.com/docs).",
        retry_after_secs(remaining),
        WINDOW.as_secs() / 60,
    )
}

/// The answer to a `/v1/sql` query of a banned client.
pub(crate) fn banned_response(remaining: Duration) -> Response {
    let retry_after = retry_after_secs(remaining);
    let body = APIError::StatusMsgJson {
        status: StatusCode::FORBIDDEN,
        message: json!({
            "type": "sql_timeout_ban",
            "message": banned_message(remaining),
            "banned_for": retry_after,
        }),
    };
    ([(RETRY_AFTER, retry_after)], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_rounds_the_wait_up() {
        assert!(banned_message(Duration::from_millis(1_500)).contains("another 2 seconds"));
    }

    #[test]
    fn banned_response_is_403_with_retry_after() {
        let response = banned_response(Duration::from_millis(3_599_500));
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()[RETRY_AFTER], "3600");
    }

    #[tokio::test]
    #[ignore = "needs a throwaway Redis at TEST_REDIS_URL"]
    async fn repeated_timeouts_ban_only_that_client() {
        let url = std::env::var("TEST_REDIS_URL").expect("TEST_REDIS_URL");
        let redis = redis::Client::open(url)
            .unwrap()
            .get_connection_manager()
            .await
            .unwrap();
        let (slow, other) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        record_timeout(&redis, &other).await;
        for _ in 1..THRESHOLD {
            record_timeout(&redis, &slow).await;
        }
        assert_eq!(ban_remaining(&redis, &slow).await, None);
        record_timeout(&redis, &slow).await;
        let remaining = ban_remaining(&redis, &slow).await.unwrap();
        assert!(remaining <= BAN && remaining > BAN / 2);
        assert_eq!(ban_remaining(&redis, &other).await, None);
    }
}
