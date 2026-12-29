//! The API side of the burst bans (`api_watcher::Bursts`): their Redis store, logs and the
//! message a banned client gets. `services::api_watcher` runs the detector.
//!
//! Bans live in the hash `api-watcher:v1:burst-bans` for a week after they start, which is how a
//! client banned again gets the longer ban. An operator lifts one with `HDEL`. The allow list of
//! the swarm bans (`api-watcher:v1:allow`) applies to them too.

use core::net::IpAddr;

use api_watcher::{BurstBan, BurstScope, Client};
use redis::AsyncCommands as _;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

const BANS_KEY: &str = "api-watcher:v1:burst-bans";

/// Which requests a [`StoredBan`] covers. Tagged, so a newer version's scope is recognizable.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
enum StoredScope {
    Caller {
        ip: IpAddr,
        worker: Option<String>,
        banned_user_agent: String,
        banned_route: String,
    },
    Client {
        ip: IpAddr,
        worker: Option<String>,
    },
    Group {
        key: String,
        banned_route: String,
    },
    /// Written by a newer version; kept in the store for it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredBan {
    #[serde(flatten)]
    scope: StoredScope,
    from_ms: u64,
    until_ms: u64,
    repeat: bool,
    load: f64,
    total_load: f64,
    pressure: f64,
    user_agent: String,
    route: String,
}

impl From<&BurstBan> for StoredBan {
    fn from(ban: &BurstBan) -> Self {
        let worker = |client: &Client| client.worker.as_deref().map(str::to_owned);
        Self {
            scope: match &ban.scope {
                BurstScope::Caller {
                    client,
                    user_agent,
                    route,
                } => StoredScope::Caller {
                    ip: client.ip,
                    worker: worker(client),
                    banned_user_agent: user_agent.to_string(),
                    banned_route: route.to_string(),
                },
                BurstScope::Client(client) => StoredScope::Client {
                    ip: client.ip,
                    worker: worker(client),
                },
                BurstScope::Group { key, route } => StoredScope::Group {
                    key: key.to_string(),
                    banned_route: route.to_string(),
                },
            },
            from_ms: ban.from_ms,
            until_ms: ban.until_ms,
            repeat: ban.repeat,
            load: ban.load,
            total_load: ban.total_load,
            pressure: ban.pressure,
            user_agent: ban.user_agent.to_string(),
            route: ban.route.to_string(),
        }
    }
}

const UNKNOWN_SCOPE: &str = "unknown scope";

impl TryFrom<StoredBan> for BurstBan {
    type Error = &'static str;

    fn try_from(s: StoredBan) -> Result<Self, Self::Error> {
        let client = |ip, worker: Option<String>| Client {
            ip,
            worker: worker.map(Into::into),
        };
        Ok(Self {
            scope: match s.scope {
                StoredScope::Caller {
                    ip,
                    worker,
                    banned_user_agent,
                    banned_route,
                } => BurstScope::Caller {
                    client: client(ip, worker),
                    user_agent: banned_user_agent.into(),
                    route: banned_route.into(),
                },
                StoredScope::Client { ip, worker } => BurstScope::Client(client(ip, worker)),
                StoredScope::Group { key, banned_route } => BurstScope::Group {
                    key: key.parse()?,
                    route: banned_route.into(),
                },
                StoredScope::Unknown => return Err(UNKNOWN_SCOPE),
            },
            from_ms: s.from_ms,
            until_ms: s.until_ms,
            repeat: s.repeat,
            load: s.load,
            total_load: s.total_load,
            pressure: s.pressure,
            user_agent: s.user_agent.into(),
            route: s.route.into(),
        })
    }
}

const fn scope_name(scope: &BurstScope) -> &'static str {
    match scope {
        BurstScope::Caller { .. } => "caller",
        BurstScope::Client(_) => "client",
        BurstScope::Group { .. } => "group",
    }
}

/// Whom the ban hits: `<address>`, `<address>/<worker zone>` or the group's key.
fn target(scope: &BurstScope) -> String {
    match scope {
        BurstScope::Caller { client, .. } | BurstScope::Client(client) => client
            .worker
            .as_ref()
            .map_or_else(|| client.ip.to_string(), |w| format!("{}/{w}", client.ip)),
        BurstScope::Group { key, .. } => key.to_string(),
    }
}

/// The ban's field in the hash.
fn field(ban: &BurstBan) -> String {
    format!(
        "{}|{}|{}",
        scope_name(&ban.scope),
        target(&ban.scope),
        ban.from_ms
    )
}

pub(super) async fn store(
    redis: &mut ConnectionManager,
    ban: &BurstBan,
) -> Result<(), Box<dyn core::error::Error + Send + Sync>> {
    let json = serde_json::to_string(&StoredBan::from(ban))?;
    let () = redis.hset(BANS_KEY, field(ban), json).await?;
    Ok(())
}

/// Reads the bans that started within `window_ms` and drops older ones from the store.
pub(super) async fn load(
    redis: &mut ConnectionManager,
    now_ms: u64,
    window_ms: u64,
) -> Result<Vec<BurstBan>, redis::RedisError> {
    let entries: Vec<(String, String)> = redis.hgetall(BANS_KEY).await?;
    let mut bans = Vec::with_capacity(entries.len());
    let mut stale = Vec::new();
    for (field, json) in entries {
        let parsed = serde_json::from_str::<StoredBan>(&json)
            .ok()
            .ok_or("bad JSON")
            .and_then(BurstBan::try_from);
        match parsed {
            Ok(ban) if now_ms.saturating_sub(ban.from_ms) < window_ms => bans.push(ban),
            Ok(_) => stale.push(field),
            Err(UNKNOWN_SCOPE) => {}
            Err(e) => {
                debug!("Dropping unreadable burst ban {field}: {e}");
                stale.push(field);
            }
        }
    }
    if !stale.is_empty() {
        let () = redis.hdel(BANS_KEY, stale).await?;
    }
    Ok(bans)
}

pub(super) fn report(ban: &BurstBan) {
    metrics::counter!(
        "api_watcher_burst_bans",
        "scope" => scope_name(&ban.scope),
        "repeat" => if ban.repeat { "true" } else { "false" },
    )
    .increment(1);
    warn!(
        target_client = %target(&ban.scope),
        scope = scope_name(&ban.scope),
        minutes = ban.until_ms.saturating_sub(ban.from_ms) / 60_000,
        repeat = ban.repeat,
        load = ban.load,
        total_load = ban.total_load,
        pressure = ban.pressure,
        user_agent = %ban.user_agent,
        route = %ban.route,
        field = field(ban),
        "API watcher banned a burst of ClickHouse queries without an API key",
    );
}

/// What a banned client is told; `minutes` are left.
pub(crate) fn message(ban: &BurstBan, minutes: u64) -> String {
    let blocked = match &ban.scope {
        BurstScope::Caller { route, .. } => {
            format!(
                "This client kept {:.0} or more database queries running at once on {route} while \
                 the database was overloaded. Its requests to that endpoint",
                ban.load.floor()
            )
        }
        BurstScope::Client(_) => format!(
            "This client kept {:.0} or more database queries running at once while the database \
             was overloaded. Its requests",
            ban.load.floor()
        ),
        BurstScope::Group { route, .. } => format!(
            "The database is overloaded, and requests like this one to {route} cause a large part \
             of it. They"
        ),
    };
    format!(
        "{blocked} are blocked for {minutes} more minutes. Send one request at a time, and reuse \
         answers. Requests with an API key are never blocked by this; ask for one on Discord \
         (https://discord.gg/XMF9Xrgfqu)."
    )
}

#[cfg(test)]
mod tests {
    use api_watcher::SwarmKey;

    use super::*;

    fn ban(scope: BurstScope) -> BurstBan {
        BurstBan {
            scope,
            from_ms: 1,
            until_ms: 2,
            repeat: true,
            load: 2.5,
            total_load: 40.0,
            pressure: 0.5,
            user_agent: "node".into(),
            route: "/v1/x".into(),
        }
    }

    #[test]
    fn stored_bans_round_trip() {
        let client = Client {
            ip: "2a06:98c0:3600::103".parse().unwrap(),
            worker: Some("a.example".into()),
        };
        let bans = [
            ban(BurstScope::Caller {
                client: client.clone(),
                user_agent: "node".into(),
                route: "/v1/x".into(),
            }),
            ban(BurstScope::Client(client)),
            ban(BurstScope::Group {
                key: SwarmKey::Site("a.example".into()),
                route: "/v1/x".into(),
            }),
        ];
        for ban in &bans {
            let json = serde_json::to_string(&StoredBan::from(ban)).unwrap();
            let back = BurstBan::try_from(serde_json::from_str::<StoredBan>(&json).unwrap());
            assert_eq!(back.as_ref(), Ok(ban), "{json}");
        }
        assert_eq!(field(&bans[0]), "caller|2a06:98c0:3600::103/a.example|1");
        assert_eq!(field(&bans[2]), "group|site:a.example|1");

        let newer = serde_json::to_string(&StoredBan::from(&bans[1]))
            .unwrap()
            .replace("\"client\"", "\"someday\"");
        let newer = serde_json::from_str::<StoredBan>(&newer).unwrap();
        assert_eq!(BurstBan::try_from(newer), Err(UNKNOWN_SCOPE));
    }
}
