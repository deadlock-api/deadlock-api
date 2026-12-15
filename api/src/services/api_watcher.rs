//! Runs the API watcher (`crates/api-watcher`) on this replica's requests: it finds swarms, many
//! addresses without an API key that act as one caller and together use more than twice a
//! per-IP limit, and bans them as precisely as their traffic allows.
//!
//! Every request becomes an [`Event`] with the rate limit charges the request was billed
//! ([`record_charge`], called by the rate limiter). A background task feeds them to the
//! [`Watcher`] and stores its bans in Redis (`api-watcher:v1:bans`, one JSON entry per ban), so
//! both replicas enforce them and an operator can lift one (`HDEL`). Bans stay in the hash for a
//! week after they start, which is how a swarm banned again gets the longer ban. Swarm keys in
//! the set `api-watcher:v1:allow` (`site:<host>` or `headers:<hash>`) are never banned.
//! `middleware::api_watch` turns banned requests away while the `api_watcher_bans` feature flag
//! is on; off (the default), bans are only logged and stored.

use core::net::IpAddr;
use core::time::Duration;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use api_watcher::{
    Ban, BanReason, BanScope, Charge, Config, Event, IpQuota, KeyMode, Keys, Net, SwarmKey,
    SwarmStats, Watcher, fnv1a, site_of,
};
use arc_swap::ArcSwap;
use axum::http::{HeaderMap, Method};
use redis::AsyncCommands as _;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use crate::services::rate_limiter::{Quota, Scope};
use crate::utils::request::header_str;

const BANS_KEY: &str = "api-watcher:v1:bans";
const ALLOW_KEY: &str = "api-watcher:v1:allow";
/// How often the shared bans and the allow list are read back.
const SYNC_EVERY: Duration = Duration::from_secs(5);
/// Requests waiting for the watcher; past it they are dropped (and counted), never awaited.
const QUEUE: usize = 20_000;

tokio::task_local! {
    static CHARGES: Arc<Mutex<Vec<Charge>>>;
}

/// The watcher's settings, also used to compute a request's swarm key.
fn config() -> Config {
    Config::default()
}

/// How requests without a site are grouped; must match [`config`].
pub(crate) const KEY_MODE: KeyMode = KeyMode::Headers;

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Records that the current request was charged `cost` in `bucket`, whose per-IP quotas the
/// watcher compares a swarm's total against. Does nothing outside a watched request or for
/// buckets without per-IP quotas.
pub(crate) fn record_charge(bucket: &str, cost: u64, quotas: &[Quota]) {
    let ip_quotas: Arc<[IpQuota]> = quotas
        .iter()
        .filter(|q| q.scope == Scope::Ip)
        .map(|q| IpQuota {
            limit: q.limit,
            period_ms: u64::try_from(q.period.as_millis()).unwrap_or(u64::MAX),
        })
        .collect();
    if ip_quotas.is_empty() {
        return;
    }
    let charge = Charge {
        bucket: bucket.into(),
        cost,
        ip_quotas,
    };
    // Outside a watched request there is nothing to record into.
    _ = CHARGES.try_with(|charges| {
        if let Ok(mut charges) = charges.lock() {
            charges.push(charge);
        }
    });
}

/// Runs `request` collecting its charges ([`record_charge`]), and returns them with its output.
pub(crate) async fn collect_charges<F: Future>(request: F) -> (F::Output, Vec<Charge>) {
    let charges = Arc::new(Mutex::new(Vec::new()));
    let output = CHARGES.scope(Arc::clone(&charges), request).await;
    let charges = charges
        .lock()
        .map_or_else(|_| Vec::new(), |mut c| core::mem::take(&mut *c));
    (output, charges)
}

/// Headers that say nothing about the client's HTTP stack: per request, per user, or set by
/// Cloudflare and the reverse proxy.
const IGNORED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "cookie",
    "authorization",
    "x-api-key",
    "user-agent",
    "referer",
    "origin",
    "if-none-match",
    "if-modified-since",
    "x-real-ip",
    "true-client-ip",
    "cdn-loop",
    "via",
    "traceparent",
    "tracestate",
    "baggage",
    "x-request-id",
    "connection",
];

/// Headers whose values are part of the fingerprint: a client's HTTP stack sends them the same
/// way on every call, while user agents rotate.
const FINGERPRINT_VALUES: &[&str] = &[
    "accept",
    "accept-encoding",
    "accept-language",
    "sec-ch-ua",
    "sec-ch-ua-mobile",
    "sec-ch-ua-platform",
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-dest",
    "dnt",
    "priority",
    "cache-control",
    "pragma",
];

/// What the watcher groups a request by (see [`Keys`]). Header order is not used: the reverse
/// proxy rewrites it.
pub(crate) fn request_keys(
    headers: &HeaderMap,
    method: &Method,
    route: &str,
    query: Option<&str>,
) -> Keys {
    let mut names: Vec<&str> = headers
        .keys()
        .map(axum::http::HeaderName::as_str)
        .filter(|name| {
            !IGNORED_HEADERS.contains(name)
                && !name.starts_with("cf-")
                && !name.starts_with("x-forwarded-")
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    let mut parts: Vec<&[u8]> = names.iter().map(|name| name.as_bytes()).collect();
    for name in FINGERPRINT_VALUES {
        parts.push(name.as_bytes());
        parts.push(header_str(headers, *name).unwrap_or_default().as_bytes());
    }
    let mut params: Vec<&str> = query
        .unwrap_or_default()
        .split('&')
        .filter_map(|pair| pair.split('=').next())
        .filter(|name| !name.is_empty())
        .collect();
    params.sort_unstable();
    params.dedup();
    let params = params.join(",");
    Keys {
        site: site_of(
            header_str(headers, "referer"),
            header_str(headers, "origin"),
        ),
        headers: fnv1a(&parts),
        user_agent: header_str(headers, "user-agent").unwrap_or_default().into(),
        shape: fnv1a(&[
            method.as_str().as_bytes(),
            route.as_bytes(),
            params.as_bytes(),
        ]),
    }
}

/// The watcher's side of this replica: feeds it requests and answers which are banned.
#[derive(Clone)]
pub(crate) struct ApiWatcher {
    tx: mpsc::Sender<Event>,
    /// The bans in force, swapped in by the background task.
    bans: Arc<ArcSwap<Vec<Ban>>>,
}

impl ApiWatcher {
    /// Starts the background task.
    pub(crate) fn start(redis: ConnectionManager) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE);
        let bans = Arc::new(ArcSwap::from_pointee(Vec::new()));
        tokio::spawn(run(rx, redis, Arc::clone(&bans)));
        Self { tx, bans }
    }

    /// The ban in force that turns away a request without an API key from `ip` with `key`.
    pub(crate) fn banned(&self, at_ms: u64, ip: IpAddr, key: &SwarmKey) -> Option<Ban> {
        self.bans
            .load()
            .iter()
            .find(|ban| ban.from_ms <= at_ms && at_ms < ban.until_ms && ban.matches(ip, key))
            .cloned()
    }

    /// Hands a request to the watcher, dropping it if the watcher is behind.
    pub(crate) fn observe(&self, event: Event) {
        if self.tx.try_send(event).is_err() {
            metrics::counter!("api_watcher_events_dropped").increment(1);
        }
    }
}

async fn run(
    mut rx: mpsc::Receiver<Event>,
    mut redis: ConnectionManager,
    shared: Arc<ArcSwap<Vec<Ban>>>,
) {
    let mut watcher = Watcher::new(config());
    let mut known: HashSet<(SwarmKey, u64)> = HashSet::new();
    let mut tick = tokio::time::interval(SYNC_EVERY);
    loop {
        tokio::select! {
            event = rx.recv() => {
                let Some(event) = event else { break };
                let bans = watcher.observe(&event);
                for ban in &bans {
                    if known.insert((ban.key.clone(), ban.from_ms)) {
                        report(ban);
                    }
                    if let Err(e) = store(&mut redis, ban).await {
                        warn!("Failed to store the API watcher's ban of {}: {e}", ban.key);
                    }
                }
                if !bans.is_empty() {
                    publish(&watcher, &shared);
                }
            }
            _ = tick.tick() => {
                if let Err(e) = sync(&mut redis, &mut watcher).await {
                    warn!("Failed to read the API watcher's bans: {e}");
                }
                for ban in watcher.bans() {
                    known.insert((ban.key.clone(), ban.from_ms));
                }
                publish(&watcher, &shared);
                #[expect(clippy::cast_precision_loss, reason = "gauges take f64")]
                metrics::gauge!("api_watcher_swarms").set(watcher.swarm_count() as f64);
            }
        }
    }
}

/// Makes the watcher's bans in force the ones requests are checked against.
fn publish(watcher: &Watcher, shared: &ArcSwap<Vec<Ban>>) {
    let now = now_ms();
    let active: Vec<Ban> = watcher
        .bans()
        .iter()
        .filter(|b| b.from_ms <= now && now < b.until_ms)
        .cloned()
        .collect();
    #[expect(clippy::cast_precision_loss, reason = "gauges take f64")]
    metrics::gauge!("api_watcher_active_bans").set(active.len() as f64);
    shared.store(Arc::new(active));
}

fn report(ban: &Ban) {
    let r = &ban.reason;
    metrics::counter!(
        "api_watcher_bans",
        "scope" => scope_name(ban.scope),
        "repeat" => if ban.repeat { "true" } else { "false" },
    )
    .increment(1);
    warn!(
        key = %ban.key,
        scope = scope_name(ban.scope),
        nets = ?ban.nets.iter().map(ToString::to_string).collect::<Vec<_>>(),
        key_ips = ban.key_ips.len(),
        minutes = ban.until_ms.saturating_sub(ban.from_ms) / 60_000,
        repeat = ban.repeat,
        bucket = %r.bucket,
        used = r.used,
        limit = r.quota.limit,
        period_s = r.quota.period_ms / 1000,
        part_share = r.part_share,
        ips = r.stats.ips,
        dense_share = r.stats.dense_share,
        rotating_share = r.stats.rotating_share,
        user_agents = ?r.top_user_agents,
        "API watcher banned a swarm of addresses without an API key",
    );
}

const fn scope_name(scope: BanScope) -> &'static str {
    match scope {
        BanScope::DenseNets => "dense_nets",
        BanScope::RotatingIps => "rotating_ips",
    }
}

/// A [`Ban`] as stored in Redis.
#[derive(Debug, Serialize, Deserialize)]
struct StoredBan {
    key: String,
    scope: String,
    nets: Vec<String>,
    key_ips: Vec<IpAddr>,
    ips: Vec<IpAddr>,
    from_ms: u64,
    until_ms: u64,
    repeat: bool,
    bucket: String,
    used: u64,
    part_share: f64,
    limit: u64,
    period_ms: u64,
    swarm_ips: usize,
    dense_share: f64,
    rotating_share: f64,
    v6_share: f64,
    user_agents: Vec<String>,
}

fn field(ban: &Ban) -> String {
    format!("{}|{}", ban.key, ban.from_ms)
}

impl From<&Ban> for StoredBan {
    fn from(ban: &Ban) -> Self {
        let r = &ban.reason;
        Self {
            key: ban.key.to_string(),
            scope: scope_name(ban.scope).to_owned(),
            nets: ban.nets.iter().map(ToString::to_string).collect(),
            key_ips: ban.key_ips.clone(),
            ips: ban.ips.clone(),
            from_ms: ban.from_ms,
            until_ms: ban.until_ms,
            repeat: ban.repeat,
            bucket: r.bucket.to_string(),
            used: r.used,
            part_share: r.part_share,
            limit: r.quota.limit,
            period_ms: r.quota.period_ms,
            swarm_ips: r.stats.ips,
            dense_share: r.stats.dense_share,
            rotating_share: r.stats.rotating_share,
            v6_share: r.stats.v6_share,
            user_agents: r.top_user_agents.iter().map(ToString::to_string).collect(),
        }
    }
}

impl TryFrom<StoredBan> for Ban {
    type Error = &'static str;

    fn try_from(s: StoredBan) -> Result<Self, Self::Error> {
        let scope = match s.scope.as_str() {
            "dense_nets" => BanScope::DenseNets,
            "rotating_ips" => BanScope::RotatingIps,
            _ => return Err("unknown scope"),
        };
        let mut key_ips = s.key_ips;
        key_ips.sort_unstable();
        let mut ips = s.ips;
        ips.sort_unstable();
        Ok(Self {
            key: s.key.parse()?,
            scope,
            nets: s
                .nets
                .iter()
                .map(|n| n.parse::<Net>())
                .collect::<Result<_, _>>()?,
            key_ips,
            ips,
            from_ms: s.from_ms,
            until_ms: s.until_ms,
            repeat: s.repeat,
            reason: BanReason {
                bucket: s.bucket.into(),
                used: s.used,
                part_share: s.part_share,
                quota: IpQuota {
                    limit: s.limit,
                    period_ms: s.period_ms,
                },
                stats: SwarmStats {
                    ips: s.swarm_ips,
                    dense_share: s.dense_share,
                    rotating_share: s.rotating_share,
                    v6_share: s.v6_share,
                    ..SwarmStats::default()
                },
                top_user_agents: s.user_agents.into_iter().map(Into::into).collect(),
            },
        })
    }
}

async fn store(
    redis: &mut ConnectionManager,
    ban: &Ban,
) -> Result<(), Box<dyn core::error::Error>> {
    let json = serde_json::to_string(&StoredBan::from(ban))?;
    let () = redis.hset(BANS_KEY, field(ban), json).await?;
    Ok(())
}

/// Reads the shared bans (dropping those older than the repeat window) and the allow list into
/// `watcher`.
async fn sync(
    redis: &mut ConnectionManager,
    watcher: &mut Watcher,
) -> Result<(), redis::RedisError> {
    let entries: Vec<(String, String)> = redis.hgetall(BANS_KEY).await?;
    let now = now_ms();
    let window = watcher.config().repeat_window_ms;
    let mut bans = Vec::with_capacity(entries.len());
    let mut stale = Vec::new();
    for (field, json) in entries {
        let parsed = serde_json::from_str::<StoredBan>(&json)
            .ok()
            .ok_or("bad JSON")
            .and_then(Ban::try_from);
        match parsed {
            Ok(ban) if now.saturating_sub(ban.from_ms) < window => bans.push(ban),
            Ok(_) => stale.push(field),
            Err(e) => {
                debug!("Dropping unreadable API watcher ban {field}: {e}");
                stale.push(field);
            }
        }
    }
    if !stale.is_empty() {
        let () = redis.hdel(BANS_KEY, stale).await?;
    }
    watcher.set_bans(bans);
    let allowed: Vec<String> = redis.smembers(ALLOW_KEY).await?;
    watcher.set_allowed(allowed.iter().filter_map(|k| k.parse().ok()).collect());
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn keys_ignore_user_agents_values_and_volatile_headers() {
        let base = [
            ("accept", "*/*"),
            ("accept-encoding", "gzip, br"),
            ("referer", "https://www.Farm.example/x"),
        ];
        let a = request_keys(
            &headers(&[
                base[0],
                base[1],
                base[2],
                ("user-agent", "A"),
                ("cf-ray", "1-ARN"),
            ]),
            &Method::GET,
            "/v1/x",
            Some("b=1&a=2"),
        );
        let b = request_keys(
            &headers(&[
                base[0],
                base[1],
                base[2],
                ("user-agent", "B"),
                ("cf-ray", "2-FRA"),
            ]),
            &Method::GET,
            "/v1/x",
            Some("a=9&b=3"),
        );
        assert_eq!(a.site.as_deref(), Some("farm.example"));
        assert_eq!((a.headers, a.shape), (b.headers, b.shape));
        assert_ne!(a.user_agent, b.user_agent);
        // Another Accept or another set of headers is another client.
        let c = request_keys(
            &headers(&[("accept", "application/json"), base[1]]),
            &Method::GET,
            "/v1/x",
            None,
        );
        let d = request_keys(
            &headers(&[base[0], base[1], ("dnt", "1")]),
            &Method::GET,
            "/v1/x",
            None,
        );
        assert_ne!(a.headers, c.headers);
        assert_ne!(a.headers, d.headers);
    }

    #[test]
    fn key_mode_matches_the_config() {
        assert_eq!(config().key_mode, KEY_MODE);
    }

    #[test]
    fn stored_bans_round_trip() {
        let ban = Ban {
            key: SwarmKey::Site("farm.example".into()),
            scope: BanScope::RotatingIps,
            nets: vec!["43.172.0.0/16".parse().unwrap()],
            key_ips: vec!["1.2.3.4".parse().unwrap()],
            ips: Vec::new(),
            from_ms: 1,
            until_ms: 2,
            repeat: true,
            reason: BanReason {
                bucket: "clickhouse_cost".into(),
                used: 3,
                part_share: 0.5,
                quota: IpQuota {
                    limit: 4,
                    period_ms: 5,
                },
                stats: SwarmStats {
                    ips: 6,
                    ..SwarmStats::default()
                },
                top_user_agents: vec!["ua".into()],
            },
        };
        let stored = StoredBan::from(&ban);
        let json = serde_json::to_string(&stored).unwrap();
        let back = Ban::try_from(serde_json::from_str::<StoredBan>(&json).unwrap()).unwrap();
        assert_eq!(back, ban);
    }

    #[tokio::test]
    async fn charges_are_collected_per_request() {
        let quotas = [
            Quota::new(Scope::Ip, 10, Duration::from_mins(1)),
            Quota::new(Scope::Key, 99, Duration::from_mins(1)),
        ];
        let ((), charges) = collect_charges(async {
            record_charge("b", 3, &quotas);
            record_charge(
                "keys_only",
                1,
                &[Quota::new(Scope::Key, 1, Duration::from_mins(1))],
            );
        })
        .await;
        assert_eq!(charges.len(), 1);
        assert_eq!(charges[0].cost, 3);
        assert_eq!(
            &*charges[0].ip_quotas,
            &[IpQuota {
                limit: 10,
                period_ms: 60_000
            }]
        );
        // Outside a request, nothing happens.
        record_charge("b", 1, &quotas);
    }
}
