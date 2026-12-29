//! Replays real and synthetic requests through a [`Watcher`] and scores its bans.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use api_watcher::{Alert, Ban, Config, Event, HOUR_MS, History, Keys, Watcher, fnv1a};

use crate::data::Data;
use crate::model::ChargeModel;
use crate::scenarios::{Expect, Scenario, SimEvent};

/// Real sites and user agents known to be pools (2026-12-14 and 2026-12-26 analyses). The ban
/// rule decides whether they qualify; the report shows them apart from the collateral.
const KNOWN_POOL_SITES: &[&str] = &[
    "deadlockitembuilder.com",
    "deadbuff.net",
    "locktv.org",
    "chudlock.com",
    "deadlockhandbook.com",
];
/// A known pool's address with at least this many requests on its site over the replay is
/// probably a real visitor (the farms' addresses averaged ~4 a day, real ones ~20).
const RETURNING_REQUESTS: u32 = 10;
const KNOWN_POOL_UAS: &[&str] = &["sybil-deadlock"];

#[derive(Debug, Default, Clone)]
pub(crate) struct Tally {
    pub(crate) requests: u64,
    pub(crate) blocked: u64,
    pub(crate) units: u64,
    pub(crate) blocked_units: u64,
}

impl Tally {
    const fn add(&mut self, blocked: bool, units: u64) {
        self.requests = self.requests.saturating_add(1);
        self.units = self.units.saturating_add(units);
        if blocked {
            self.blocked = self.blocked.saturating_add(1);
            self.blocked_units = self.blocked_units.saturating_add(units);
        }
    }

    pub(crate) fn blocked_unit_share(&self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "a share")]
        let share = self.blocked_units as f64 / self.units.max(1) as f64;
        share
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ScenarioResult {
    pub(crate) attacker: Tally,
    /// Real users inside the scenario (crowds, a legit site on a shared pool).
    pub(crate) users: Tally,
    /// Time from the scenario's start to the first blocked attacker request.
    pub(crate) first_block_after_ms: Option<u64>,
}

pub(crate) struct Report {
    pub(crate) scenarios: Vec<ScenarioResult>,
    /// Real requests of the known pools.
    pub(crate) known_pools: HashMap<Arc<str>, Tally>,
    /// Real requests of everyone else, blocked ones by actor (site, else user agent).
    pub(crate) real: Tally,
    pub(crate) collateral: HashMap<Arc<str>, Tally>,
    /// Blocked requests of known pools' returning addresses (see [`RETURNING_REQUESTS`]): likely
    /// real visitors of a farmed site.
    pub(crate) returning_blocked: HashMap<Arc<str>, Tally>,
    pub(crate) bans: Vec<Ban>,
    pub(crate) alerts: Vec<Alert>,
    pub(crate) seconds: f64,
}

impl Report {
    /// Real requests outside the known pools that were turned away.
    pub(crate) fn collateral_requests(&self) -> u64 {
        self.collateral.values().map(|t| t.blocked).sum()
    }
}

fn actor_of(data: &Data, site: u32, ua: u32) -> Arc<str> {
    data.tables
        .sites
        .get(usize::try_from(site).unwrap_or(0))
        .cloned()
        .flatten()
        .map_or_else(
            || {
                let ua = data
                    .tables
                    .uas
                    .get(usize::try_from(ua).unwrap_or(0))
                    .map_or("", |u| &**u);
                Arc::from(format!("ua:{}", ua.chars().take(60).collect::<String>()))
            },
            |site| Arc::from(format!("site:{site}")),
        )
}

fn known_pool(actor: &str) -> bool {
    actor
        .strip_prefix("site:")
        .is_some_and(|s| KNOWN_POOL_SITES.contains(&s))
        || actor
            .strip_prefix("ua:")
            .is_some_and(|u| KNOWN_POOL_UAS.iter().any(|p| u.starts_with(p)))
}

/// Stores new bans and replaces grown ones (same key and start).
fn upsert(bans: &mut Vec<Ban>, new: Vec<Ban>) {
    for ban in new {
        match bans
            .iter_mut()
            .find(|b| b.key == ban.key && b.from_ms == ban.from_ms)
        {
            Some(old) => *old = ban,
            None => bans.push(ban),
        }
    }
}

/// Replays `data` from `from_ms` to `to_ms` (all if `None`) with `synthetic` merged in. Requests
/// before `score_from_ms` only warm up the watcher's history and aren't counted.
#[expect(
    clippy::too_many_lines,
    reason = "one replay loop with its bookkeeping"
)]
pub(crate) fn run(
    config: &Config,
    data: &Data,
    model: &ChargeModel,
    scenarios: &[Scenario],
    synthetic: &[SimEvent],
    range: Option<(u64, u64)>,
    score_from_ms: u64,
) -> Report {
    let started = Instant::now();
    let mut watcher = Watcher::new(config.clone());
    let (from, to) = range.unwrap_or((0, u64::MAX));
    let first = data
        .records
        .iter()
        .find(|r| r.ts_ms >= from)
        .map_or(0, |r| r.ts_ms);
    watcher.set_history(History::new(Some(first / HOUR_MS)));
    let pool_sites: Vec<bool> = data
        .tables
        .sites
        .iter()
        .map(|s| s.as_deref().is_some_and(|s| KNOWN_POOL_SITES.contains(&s)))
        .collect();
    let mut site_ip_requests: HashMap<(u32, u32), u32> = HashMap::new();
    for r in &data.records {
        if pool_sites
            .get(usize::try_from(r.site).unwrap_or(0))
            .copied()
            .unwrap_or(false)
        {
            let n = site_ip_requests.entry((r.site, r.ip)).or_default();
            *n = n.saturating_add(1);
        }
    }
    let mut returning_blocked: HashMap<Arc<str>, Tally> = HashMap::new();
    let mut alerts = Vec::new();
    let mut results = vec![ScenarioResult::default(); scenarios.len()];
    let mut known_pools: HashMap<Arc<str>, Tally> = HashMap::new();
    let mut real = Tally::default();
    let mut collateral: HashMap<Arc<str>, Tally> = HashMap::new();
    let mut actors: HashMap<(u32, u32), (Arc<str>, bool)> = HashMap::new();
    let mut shapes: HashMap<(u16, u32), u64> = HashMap::new();
    let mut bans = Vec::new();
    // The API's watcher ignores the MCP server (`api_watch::IGNORED_PREFIXES`).
    let ignored: Vec<bool> = data
        .tables
        .routes
        .iter()
        .map(|r| {
            r.split_once(' ')
                .is_some_and(|(_, path)| path.starts_with("/v1/mcp"))
        })
        .collect();

    let mut real_iter = data
        .records
        .iter()
        .filter(|r| {
            r.ts_ms >= from
                && r.ts_ms < to
                && !ignored.get(usize::from(r.route)).copied().unwrap_or(false)
        })
        .peekable();
    let mut synthetic_iter = synthetic
        .iter()
        .filter(|e| e.at_ms >= from && e.at_ms < to)
        .peekable();

    loop {
        let take_real = match (real_iter.peek(), synthetic_iter.peek()) {
            (Some(r), Some(s)) => r.ts_ms <= s.at_ms,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if take_real {
            let Some(r) = real_iter.next() else { break };
            let tables = &data.tables;
            let (Some(&ip), Some(ua)) = (
                tables.ips.get(usize::try_from(r.ip).unwrap_or(usize::MAX)),
                tables.uas.get(usize::try_from(r.ua).unwrap_or(usize::MAX)),
            ) else {
                continue;
            };
            let shape = *shapes.entry((r.route, r.params)).or_insert_with(|| {
                let route = tables.routes.get(usize::from(r.route)).map_or("", |s| &**s);
                let params = tables
                    .params
                    .get(usize::try_from(r.params).unwrap_or(usize::MAX))
                    .map_or("", |s| &**s);
                fnv1a(&[route.as_bytes(), params.as_bytes()])
            });
            let keys = Keys {
                site: tables
                    .sites
                    .get(usize::try_from(r.site).unwrap_or(0))
                    .cloned()
                    .flatten(),
                headers: r.headers,
                user_agent: Arc::clone(ua),
                shape,
                ..Keys::default()
            };
            let key = watcher.key(&keys);
            let blocked = watcher.banned(r.ts_ms, ip, false, &key).is_some();
            let units = model.ch_units(r.route, r.ch_kb);
            let (actor, pool) = actors
                .entry((r.site, r.ua))
                .or_insert_with(|| {
                    let actor = actor_of(data, r.site, r.ua);
                    let pool = known_pool(&actor);
                    (actor, pool)
                })
                .clone();
            if r.ts_ms < score_from_ms {
            } else if pool {
                if blocked
                    && site_ip_requests
                        .get(&(r.site, r.ip))
                        .is_some_and(|&n| n >= RETURNING_REQUESTS)
                {
                    returning_blocked
                        .entry(Arc::clone(&actor))
                        .or_default()
                        .add(true, units);
                }
                known_pools.entry(actor).or_default().add(blocked, units);
            } else {
                real.add(blocked, units);
                if blocked {
                    collateral.entry(actor).or_default().add(true, units);
                }
            }
            let charges = if blocked {
                Vec::new()
            } else {
                model.charges(r.route, r.ch_kb)
            };
            upsert(
                &mut bans,
                watcher.observe(&Event {
                    at_ms: r.ts_ms,
                    ip,
                    keyed: false,
                    keys,
                    charges,
                    ch_ms: 0,
                }),
            );
        } else {
            let Some(s) = synthetic_iter.next() else {
                break;
            };
            let keys = Keys {
                site: s.site.clone(),
                headers: s.headers,
                user_agent: Arc::clone(&s.ua),
                shape: s.shape,
                ..Keys::default()
            };
            let key = watcher.key(&keys);
            let blocked = watcher.banned(s.at_ms, s.ip, false, &key).is_some();
            let units = model.ch_units(s.route, s.ch_kb);
            if let (Some(result), Some(scenario)) = (
                results.get_mut(usize::from(s.scenario)),
                scenarios.get(usize::from(s.scenario)),
            ) {
                if s.attacker {
                    result.attacker.add(blocked, units);
                    if blocked && result.first_block_after_ms.is_none() {
                        result.first_block_after_ms =
                            Some(s.at_ms.saturating_sub(scenario.start_ms));
                    }
                } else {
                    result.users.add(blocked, units);
                }
            }
            let charges = if blocked {
                Vec::new()
            } else {
                model.charges(s.route, s.ch_kb)
            };
            upsert(
                &mut bans,
                watcher.observe(&Event {
                    at_ms: s.at_ms,
                    ip: s.ip,
                    keyed: false,
                    keys,
                    charges,
                    ch_ms: 0,
                }),
            );
        }
        for close in watcher.take_hour_closes() {
            watcher.commit_known(&close);
        }
        alerts.extend(watcher.take_alerts());
    }
    Report {
        scenarios: results,
        known_pools,
        real,
        collateral,
        returning_blocked,
        bans,
        alerts,
        seconds: started.elapsed().as_secs_f64(),
    }
}

/// Scores a run: whether it met every hard requirement, and how much attacker cost it blocked.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Score {
    /// No crowd scenario lost a request and no real request outside the known pools was blocked.
    pub(crate) clean: bool,
    /// Mean share of attacker cost blocked over the scenarios that expect a ban.
    pub(crate) caught: f64,
    /// The same over the hard scenarios.
    pub(crate) caught_hard: f64,
    pub(crate) collateral: u64,
    pub(crate) crowd_blocked: u64,
}

pub(crate) fn score(scenarios: &[Scenario], report: &Report) -> Score {
    let mut caught = Vec::new();
    let mut hard = Vec::new();
    let mut crowd_blocked = 0_u64;
    for (scenario, result) in scenarios.iter().zip(&report.scenarios) {
        crowd_blocked = crowd_blocked.saturating_add(result.users.blocked);
        match scenario.expect {
            Expect::Ban => caught.push(result.attacker.blocked_unit_share()),
            Expect::Hard => hard.push(result.attacker.blocked_unit_share()),
            Expect::NoBan => crowd_blocked = crowd_blocked.saturating_add(result.attacker.blocked),
        }
    }
    let mean = |v: &[f64]| {
        #[expect(clippy::cast_precision_loss, reason = "a count")]
        let n = v.len().max(1) as f64;
        v.iter().sum::<f64>() / n
    };
    let collateral = report.collateral_requests();
    Score {
        clean: crowd_blocked == 0 && collateral == 0,
        caught: mean(&caught),
        caught_hard: mean(&hard),
        collateral,
        crowd_blocked,
    }
}
