//! What the API charges a request without an API key, per rate limit bucket, modelled from the
//! route and what `ClickHouse` read. Copied from the `RateLimit` policies in `api/src`.
//!
//! Buckets charged only on some paths (salts and metadata from Steam or S3, match history Steam
//! fetches) are left out: the logs can't tell those paths apart, and leaving them out can only
//! make the simulated watcher ban less. Batch routes charge per account in the API; the export
//! has no parameter values, so they count one account per request here.

use std::sync::Arc;

use api_watcher::{Charge, IpQuota};

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;

#[derive(Debug, Clone, Copy)]
enum Cost {
    PerRequest,
    /// Each started compressed megabyte, times `tenths / 10` (`clickhouse_budget`).
    ChUnits {
        tenths: u64,
    },
}

#[derive(Debug, Clone)]
struct Rule {
    bucket: Arc<str>,
    quotas: Arc<[IpQuota]>,
    cost: Cost,
}

fn rule(bucket: &str, quotas: &[(u64, u64)], cost: Cost) -> Rule {
    Rule {
        bucket: bucket.into(),
        quotas: quotas
            .iter()
            .map(|&(limit, period_ms)| IpQuota { limit, period_ms })
            .collect(),
        cost,
    }
}

/// The routes the `clickhouse_cost` budget covers, besides `/v1/analytics/*` and
/// `/v1/commands/*`.
const BUDGET_ROUTES: &[&str] = &[
    "GET /v1/players/{account_id}/match-history",
    "GET /v1/players/{account_id}/mate-stats",
    "GET /v1/players/{account_id}/enemy-stats",
    "GET /v1/players/hero-stats",
    "GET /v1/players/{account_id}/hero-stats",
    "GET /v1/players/rank/distribution",
    "GET /v1/players/recent-matches",
    "GET /v1/players/{account_id}/year-recap",
    "GET /v1/players/scoreboard",
    "GET /v1/matches/badge-distribution",
];

fn rules_for(route: &str) -> Vec<Rule> {
    let ch = |tenths| {
        rule(
            "clickhouse_cost",
            &[(26_000, MIN), (65_000, HOUR)],
            Cost::ChUnits { tenths },
        )
    };
    let accounts = |bucket| rule(bucket, &[(10_000, MIN), (100_000, HOUR)], Cost::PerRequest);
    let mut rules = Vec::new();
    let path = route.split_once(' ').map_or(route, |(_, path)| path);
    let get = route.starts_with("GET ");
    if (get && (path.starts_with("/v1/analytics/") || BUDGET_ROUTES.contains(&route)))
        || path.starts_with("/v1/commands/")
    {
        rules.push(ch(10));
    }
    match route {
        "GET /v1/matches/metadata" => rules.push(ch(27)),
        "POST /v1/graphql" => {
            rules.push(ch(15));
            rules.push(rule("graphql", &[(300, MIN)], Cost::PerRequest));
        }
        "GET /v1/players/{account_id}/rank" | "GET /v1/players/rank" => {
            rules.push(accounts("rank"));
        }
        "GET /v1/players/{account_id}/region" | "GET /v1/players/region" => {
            rules.push(accounts("region"));
        }
        "GET /v1/players/recent-matches" => rules.push(accounts("recent_matches")),
        "GET /v1/players/steam" | "GET /v1/players/{account_id}/steam" => rules.push(rule(
            "steam_profiles",
            &[(60_000, MIN), (400_000, HOUR)],
            Cost::PerRequest,
        )),
        "GET /v1/sql" => rules.push(rule("sql", &[(2, MIN), (20, HOUR)], Cost::PerRequest)),
        "POST /v1/mcp" => rules.push(rule(
            "mcp_query",
            &[(30, MIN), (300, HOUR), (400, 24 * HOUR)],
            Cost::PerRequest,
        )),
        "GET /v1/matches/demo/live/query" => {
            rules.push(rule("demo_live_query", &[(20, MIN)], Cost::PerRequest));
        }
        _ => {}
    }
    if path.starts_with("/v1/commands/") {
        rules.push(rule("command", &[(60, MIN)], Cost::PerRequest));
    }
    rules
}

/// The charges of each route, by route id.
pub(crate) struct ChargeModel {
    by_route: Vec<Vec<Rule>>,
}

impl ChargeModel {
    pub(crate) fn new(routes: &[Arc<str>]) -> Self {
        Self {
            by_route: routes.iter().map(|r| rules_for(r)).collect(),
        }
    }

    pub(crate) fn charges(&self, route: u16, ch_kb: u32) -> Vec<Charge> {
        let Some(rules) = self.by_route.get(usize::from(route)) else {
            return Vec::new();
        };
        rules
            .iter()
            .map(|r| Charge {
                bucket: Arc::clone(&r.bucket),
                cost: match r.cost {
                    Cost::PerRequest => 1,
                    Cost::ChUnits { tenths } => ch_units(ch_kb, tenths),
                },
                ip_quotas: Arc::clone(&r.quotas),
            })
            .collect()
    }

    /// The `clickhouse_cost` units of one request, if the route is in the budget.
    pub(crate) fn ch_units(&self, route: u16, ch_kb: u32) -> u64 {
        self.by_route
            .get(usize::from(route))
            .into_iter()
            .flatten()
            .find_map(|r| match r.cost {
                Cost::ChUnits { tenths } => Some(ch_units(ch_kb, tenths)),
                Cost::PerRequest => None,
            })
            .unwrap_or(0)
    }
}

/// `clickhouse_budget::cost_units`: each started megabyte times the weight, at least 1.
fn ch_units(ch_kb: u32, tenths: u64) -> u64 {
    u64::from(ch_kb)
        .saturating_mul(tenths)
        .div_ceil(10_000)
        .max(1)
}

/// The route id of `route` in `routes`, for synthetic events.
pub(crate) fn route_id(routes: &[Arc<str>], route: &str) -> Option<u16> {
    let index = routes.iter().position(|r| &**r == route)?;
    u16::try_from(index).ok()
}
