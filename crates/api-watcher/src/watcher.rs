use core::fmt;
use core::net::IpAddr;
use std::collections::HashMap;
use std::sync::Arc;

use crate::keys::{Keys, fnv1a};
use crate::net::{Cidr, Net};
use crate::window::{Decayed, SlidingSum};

/// A per-IP quota of a rate limit bucket: `limit` units within `period_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpQuota {
    pub limit: u64,
    pub period_ms: u64,
}

/// What a request was charged in one rate limit bucket, with the bucket's per-IP quotas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charge {
    pub bucket: Arc<str>,
    pub cost: u64,
    pub ip_quotas: Arc<[IpQuota]>,
}

/// One request the API served (or turned away).
#[derive(Debug, Clone)]
pub struct Event {
    pub at_ms: u64,
    pub ip: IpAddr,
    /// Sent a valid API key: such requests are limited per key, so the watcher ignores them.
    pub keyed: bool,
    pub keys: Keys,
    pub charges: Vec<Charge>,
}

/// Which [`Keys`] make up the [`SwarmKey`] of a request without a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyMode {
    /// The header fingerprint alone: catches pools that rotate user agents and calls.
    #[default]
    Headers,
    /// The header fingerprint and the call shape: splits tools that share an HTTP stack.
    HeadersShape,
    /// The header fingerprint and the user agent.
    HeadersUserAgent,
}

/// The group a request counts toward: the site it came from, else a fingerprint of how it was
/// sent (see [`KeyMode`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SwarmKey {
    Site(Arc<str>),
    Headers(u64),
}

impl SwarmKey {
    /// The swarm a request with `keys` counts toward under `mode`.
    #[must_use]
    pub fn of(keys: &Keys, mode: KeyMode) -> Self {
        if let Some(site) = &keys.site {
            return Self::Site(Arc::clone(site));
        }
        let headers = keys.headers.to_le_bytes();
        Self::Headers(match mode {
            KeyMode::Headers => keys.headers,
            KeyMode::HeadersShape => fnv1a(&[&headers, &keys.shape.to_le_bytes()]),
            KeyMode::HeadersUserAgent => fnv1a(&[&headers, keys.user_agent.as_bytes()]),
        })
    }
}

impl core::str::FromStr for SwarmKey {
    type Err = &'static str;

    /// Parses what [`fmt::Display`] writes: `site:<host>` or `headers:<16 hex digits>`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(site) = s.strip_prefix("site:") {
            return Ok(Self::Site(site.into()));
        }
        let hex = s
            .strip_prefix("headers:")
            .ok_or("expected site: or headers:")?;
        u64::from_str_radix(hex, 16)
            .map(Self::Headers)
            .ok()
            .ok_or("bad headers hash")
    }
}

impl fmt::Display for SwarmKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Site(site) => write!(f, "site:{site}"),
            Self::Headers(hash) => write!(f, "headers:{hash:016x}"),
        }
    }
}

/// The watcher's thresholds. [`Config::default`] holds the values tuned by `watcher-sim`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub key_mode: KeyMode,
    /// A pool is banned once, counted as one caller, it used more than this many times one of
    /// the per-IP quotas of a bucket.
    pub over_limit: f64,
    /// Fewest recently active addresses a pool needs; fewer are left to the per-IP limits.
    pub min_ips: usize,
    /// Largest share of a pool's requests one address may carry: a single busy client with a
    /// few occasional addresses is not a pool.
    pub max_ip_share: f64,
    /// An IPv4 /16 is dense for a swarm when at least this many of the swarm's recently active
    /// addresses are in it. A pool rents addresses in a few provider ranges; real users of one
    /// site rarely share a /16.
    pub min_net_ips: usize,
    /// The same for an IPv6 /48 (see [`Net`]).
    pub min_net_ips_v6: usize,
    /// Shared egress of many real users (VPN relays): its addresses never make a pool part.
    pub shared_egress: Vec<Cidr>,
    /// Least a part's share of the usage must come to before it is banned: a few rare charges
    /// (salts lookups on a quota of 2 per hour) are no evidence of a pool.
    pub min_part_units: f64,
    /// Addresses that switch user agent on at least this share of their requests rotate like
    /// a pool's (real users keep their browser). `None` ignores rotation.
    pub min_ua_switch_share: Option<f64>,
    /// Time constant of the decaying statistics.
    pub tau_ms: u64,
    /// Most networks one ban lists; a bigger pool is covered by its busiest ones.
    pub max_ban_nets: usize,
    /// Also ban, whatever their key, the pool's addresses that sent at least this share of
    /// their requests in the swarm and at least [`Config::ip_ban_min_weight`] recent ones.
    /// `None`: no such bans (pools are shared: their addresses carry other sites' users too).
    pub ip_ban_exclusive: Option<f64>,
    pub ip_ban_min_weight: f64,
    pub ban_ms: u64,
    /// The ban of a swarm banned again within [`Config::repeat_window_ms`].
    pub repeat_ban_ms: u64,
    pub repeat_window_ms: u64,
    /// Least time between two classifications of the same swarm.
    pub reclassify_ms: u64,
    /// Swarms without requests for this long are forgotten.
    pub idle_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            key_mode: KeyMode::Headers,
            over_limit: 2.0,
            min_ips: 50,
            max_ip_share: 0.2,
            min_net_ips: 20,
            min_net_ips_v6: 20,
            min_part_units: 20.0,
            shared_egress: SHARED_EGRESS
                .iter()
                .filter_map(|c| c.parse().ok())
                .collect(),
            min_ua_switch_share: Some(0.5),
            tau_ms: 10 * 60_000,
            max_ban_nets: 64,
            ip_ban_exclusive: None,
            ip_ban_min_weight: 3.0,
            ban_ms: 60 * 60_000,
            repeat_ban_ms: 24 * 60 * 60_000,
            repeat_window_ms: 7 * 24 * 60 * 60_000,
            reclassify_ms: 10_000,
            idle_ms: 2 * 60 * 60_000,
        }
    }
}

/// How a swarm's recent requests spread, by their decayed weights.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SwarmStats {
    /// Recently active addresses.
    pub ips: usize,
    pub max_ip_share: f64,
    pub nets: usize,
    /// Share of the three busiest networks.
    pub top_net_share: f64,
    pub v6_share: f64,
    pub user_agents: usize,
    pub top_user_agent_share: f64,
    /// Share of the requests from dense networks (see [`Config::min_net_ips`]), and their
    /// addresses.
    pub dense_share: f64,
    pub dense_ips: usize,
    /// Share of the requests from addresses that rotate user agents.
    pub rotating_share: f64,
}

/// Which part of a swarm a ban covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BanScope {
    /// The swarm's dense networks.
    DenseNets,
    /// The swarm's addresses that rotate user agents.
    RotatingIps,
}

/// Why a swarm was banned.
#[derive(Debug, Clone, PartialEq)]
pub struct BanReason {
    pub bucket: Arc<str>,
    /// What the swarm used of the bucket within the quota's period.
    pub used: u64,
    /// The banned part's estimated share of it.
    pub part_share: f64,
    pub quota: IpQuota,
    pub stats: SwarmStats,
    pub top_user_agents: Vec<Arc<str>>,
}

/// Requests without an API key with `key` from one of `nets` or `key_ips`, and requests from
/// `ips` whatever their key, are turned away until `until_ms`.
#[derive(Debug, Clone, PartialEq)]
pub struct Ban {
    pub key: SwarmKey,
    pub scope: BanScope,
    pub nets: Vec<Net>,
    /// Sorted.
    pub key_ips: Vec<IpAddr>,
    /// Sorted.
    pub ips: Vec<IpAddr>,
    pub from_ms: u64,
    pub until_ms: u64,
    /// The swarm was banned before within the repeat window.
    pub repeat: bool,
    pub reason: BanReason,
}

impl Ban {
    #[must_use]
    pub fn matches(&self, ip: IpAddr, key: &SwarmKey) -> bool {
        self.ips.binary_search(&ip).is_ok()
            || (self.key == *key
                && (self.nets.contains(&Net::of(ip)) || self.key_ips.binary_search(&ip).is_ok()))
    }
}

/// [`Config::shared_egress`] by default:
/// - Cloudflare WARP and iCloud Private Relay, whose /48s carry many real users each
///   (2026-12-15: 5.2k addresses of browsers on 24 sites a day);
/// - AI assistant sandboxes, exempt like the MCP server (user decision, 2026-12-15): Anthropic
///   (`Claude-User`, curl and scripts run by Claude) and an agent platform's IPv6 egress (curl,
///   Bun, custom connectors from ~8k addresses a day).
const SHARED_EGRESS: &[&str] = &[
    "2a09:bac0::/29",
    "104.28.0.0/16",
    "160.79.0.0/16",
    "2606:54c1::/32",
];

/// Weight below which an address, network or user agent no longer counts as active.
const ACTIVE_WEIGHT: f64 = 0.5;
/// Weight an address needs before its user agent switching counts.
const ROTATION_MIN_WEIGHT: f64 = 3.0;
/// Weight below which an entry is pruned.
const PRUNE_WEIGHT: f64 = 0.05;
/// How often (event time) expired bans and idle state are dropped.
const PRUNE_EVERY_MS: u64 = 60_000;
/// Most user agent names kept per swarm for descriptions; the counts cover all of them.
const MAX_UA_NAMES: usize = 256;
/// Most addresses a rotation ban lists.
const MAX_BAN_IPS: usize = 50_000;

#[derive(Debug, Default)]
struct IpState {
    weight: Decayed,
    /// Requests with another user agent than the address's previous one.
    switches: Decayed,
    last_ua: u64,
    /// What the address was charged, per bucket.
    costs: Vec<(Arc<str>, Decayed)>,
}

#[derive(Debug, Default)]
struct Swarm {
    total: Decayed,
    v6: Decayed,
    ips: HashMap<IpAddr, IpState>,
    nets: HashMap<Net, Decayed>,
    user_agents: HashMap<u64, (Decayed, Option<Arc<str>>)>,
    usage: HashMap<Arc<str>, Vec<(IpQuota, SlidingSum)>>,
    /// What the swarm was charged, per bucket, decaying like the address costs.
    costs: HashMap<Arc<str>, Decayed>,
    last_seen_ms: u64,
    last_classified_ms: Option<u64>,
}

/// A part of a swarm that acts as one pool.
struct Pool {
    scope: BanScope,
    share: f64,
    nets: Vec<Net>,
    ips: Vec<IpAddr>,
}

/// One network's active addresses in a swarm.
#[derive(Default)]
struct NetPart {
    ips: usize,
    weight: f64,
    max_ip: f64,
}

/// A swarm's statistics, its dense networks busiest first, and its rotating addresses.
struct Analysis {
    stats: SwarmStats,
    dense: Vec<(Net, NetPart)>,
    rotating: Vec<(IpAddr, f64)>,
}

impl Swarm {
    fn record(&mut self, event: &Event, tau_ms: u64) {
        let now = event.at_ms;
        self.total.add(now, 1.0, tau_ms);
        if event.ip.is_ipv6() {
            self.v6.add(now, 1.0, tau_ms);
        }
        let ua = fnv1a(&[event.keys.user_agent.as_bytes()]);
        let ip = self.ips.entry(event.ip).or_default();
        if ip.last_ua != 0 && ip.last_ua != ua {
            ip.switches.add(now, 1.0, tau_ms);
        }
        ip.last_ua = ua;
        ip.weight.add(now, 1.0, tau_ms);
        self.nets
            .entry(Net::of(event.ip))
            .or_default()
            .add(now, 1.0, tau_ms);
        let names = self.user_agents.len();
        let (weight, _) = self.user_agents.entry(ua).or_insert_with(|| {
            let name = (names < MAX_UA_NAMES).then(|| Arc::clone(&event.keys.user_agent));
            (Decayed::default(), name)
        });
        weight.add(now, 1.0, tau_ms);
        for charge in &event.charges {
            let windows = self
                .usage
                .entry(Arc::clone(&charge.bucket))
                .or_insert_with(|| {
                    charge
                        .ip_quotas
                        .iter()
                        .map(|q| (*q, SlidingSum::new(q.period_ms)))
                        .collect()
                });
            for (_, sum) in windows {
                sum.add(now, charge.cost);
            }
            #[expect(clippy::cast_precision_loss, reason = "exact below 2^52 units")]
            let cost = charge.cost as f64;
            self.costs
                .entry(Arc::clone(&charge.bucket))
                .or_default()
                .add(now, cost, tau_ms);
            if let Some(state) = self.ips.get_mut(&event.ip) {
                if let Some((_, d)) = state.costs.iter_mut().find(|(b, _)| *b == charge.bucket) {
                    d.add(now, cost, tau_ms);
                } else {
                    let mut d = Decayed::default();
                    d.add(now, cost, tau_ms);
                    state.costs.push((Arc::clone(&charge.bucket), d));
                }
            }
        }
        self.last_seen_ms = self.last_seen_ms.max(now);
    }

    /// The bucket quota the swarm exceeded most, by more than `factor` times its limit, with
    /// the ratio.
    fn over_limit(&mut self, now: u64, factor: f64) -> Option<(f64, Arc<str>, IpQuota, u64)> {
        let mut worst: Option<(f64, Arc<str>, IpQuota, u64)> = None;
        for (bucket, windows) in &mut self.usage {
            for (quota, sum) in windows {
                let used = sum.sum(now);
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a ratio; exact below 2^52 units"
                )]
                let ratio = used as f64 / quota.limit.max(1) as f64;
                if ratio > factor && worst.as_ref().is_none_or(|(r, ..)| ratio > *r) {
                    worst = Some((ratio, Arc::clone(bucket), *quota, used));
                }
            }
        }
        worst
    }

    fn rotates(state: &IpState, now: u64, tau_ms: u64, min_share: f64) -> bool {
        let weight = state.weight.get(now, tau_ms);
        weight >= ROTATION_MIN_WEIGHT && state.switches.get(now, tau_ms) >= min_share * weight
    }

    fn analyze(&self, now: u64, config: &Config) -> Analysis {
        let tau = config.tau_ms;
        let total = self.total.get(now, tau).max(f64::MIN_POSITIVE);
        let mut per_net: HashMap<Net, NetPart> = HashMap::new();
        let mut rotating = Vec::new();
        let (mut ips, mut max_ip, mut rotating_weight) = (0_usize, 0.0_f64, 0.0);
        for (ip, state) in &self.ips {
            let w = state.weight.get(now, tau);
            if w < ACTIVE_WEIGHT || config.shared_egress.iter().any(|c| c.contains(*ip)) {
                continue;
            }
            ips = ips.saturating_add(1);
            max_ip = max_ip.max(w);
            let part = per_net.entry(Net::of(*ip)).or_default();
            part.ips = part.ips.saturating_add(1);
            part.weight += w;
            part.max_ip = part.max_ip.max(w);
            if config
                .min_ua_switch_share
                .is_some_and(|share| Self::rotates(state, now, tau, share))
            {
                rotating_weight += w;
                rotating.push((*ip, w));
            }
        }
        let mut dense: Vec<(Net, NetPart)> = per_net
            .into_iter()
            .filter(|(net, part)| {
                part.ips
                    >= if net.is_v6() {
                        config.min_net_ips_v6
                    } else {
                        config.min_net_ips
                    }
            })
            .collect();
        dense.sort_by(|a, b| b.1.weight.total_cmp(&a.1.weight).then(a.0.cmp(&b.0)));
        let mut nets: Vec<f64> = self.nets.values().map(|d| d.get(now, tau)).collect();
        nets.sort_by(|a, b| b.total_cmp(a));
        let user_agents: Vec<f64> = self
            .user_agents
            .values()
            .map(|(d, _)| d.get(now, tau))
            .collect();
        let stats = SwarmStats {
            ips,
            max_ip_share: max_ip / total,
            nets: nets.iter().filter(|w| **w >= ACTIVE_WEIGHT).count(),
            top_net_share: nets.iter().take(3).sum::<f64>() / total,
            v6_share: self.v6.get(now, tau) / total,
            user_agents: user_agents.iter().filter(|w| **w >= ACTIVE_WEIGHT).count(),
            top_user_agent_share: user_agents.iter().copied().fold(0.0, f64::max) / total,
            dense_share: dense.iter().map(|(_, p)| p.weight).sum::<f64>() / total,
            dense_ips: dense.iter().map(|(_, p)| p.ips).sum(),
            rotating_share: rotating_weight / total,
        };
        Analysis {
            stats,
            dense,
            rotating,
        }
    }

    /// The part of the swarm that is one pool over `needed` of a quota the swarm used `used` of:
    /// its dense networks, else its rotating addresses.
    #[expect(clippy::too_many_lines, reason = "the two kinds of pool, side by side")]
    fn pool(
        &self,
        now: u64,
        config: &Config,
        bucket: &str,
        used: f64,
        needed: f64,
    ) -> Option<(Pool, SwarmStats)> {
        let tau = config.tau_ms;
        let total = self.total.get(now, tau).max(f64::MIN_POSITIVE);
        let Analysis {
            stats,
            dense,
            rotating,
        } = self.analyze(now, config);
        // A part's share of what the swarm used of `bucket`: what its own addresses were charged
        // (a few rare charges must not be spread over every request), else its request share.
        let bucket_cost = self.costs.get(bucket).map_or(0.0, |d| d.get(now, tau));
        let cost_of = |state: &IpState| {
            state
                .costs
                .iter()
                .find(|(b, _)| &**b == bucket)
                .map_or(0.0, |(_, d)| d.get(now, tau))
        };
        let share = |part_cost: f64, weight: f64| {
            if bucket_cost > 0.0 {
                part_cost / bucket_cost
            } else {
                weight / total
            }
        };
        // `max_ip`: the busiest address's requests; `max_ip_cost`: the costliest one's charges.
        // One heavy client in the part is held by its own per-IP limit, not a pool.
        let qualifies =
            |ips: usize, weight: f64, max_ip: f64, (cost, max_ip_cost): (f64, f64), share: f64| {
                ips >= config.min_ips
                    && weight > 0.0
                    && max_ip <= config.max_ip_share * weight
                    && max_ip_cost <= config.max_ip_share * cost
                    && used * share > needed
                    && used * share >= config.min_part_units
            };

        let weight: f64 = dense.iter().map(|(_, p)| p.weight).sum();
        let max_ip = dense.iter().map(|(_, p)| p.max_ip).fold(0.0, f64::max);
        let dense_nets: std::collections::HashSet<Net> = dense.iter().map(|(n, _)| *n).collect();
        let dense_costs: Vec<f64> = self
            .ips
            .iter()
            .filter(|(ip, _)| dense_nets.contains(&Net::of(**ip)))
            .map(|(_, s)| cost_of(s))
            .collect();
        let dense_cost = (
            dense_costs.iter().sum(),
            dense_costs.iter().copied().fold(0.0, f64::max),
        );
        let dense_share = share(dense_cost.0, weight);
        if qualifies(stats.dense_ips, weight, max_ip, dense_cost, dense_share) {
            let nets: Vec<Net> = dense
                .iter()
                .take(config.max_ban_nets)
                .map(|(n, _)| *n)
                .collect();
            let ips = self
                .ips
                .iter()
                .filter(|(ip, s)| {
                    s.weight.get(now, config.tau_ms) >= ACTIVE_WEIGHT
                        && nets.contains(&Net::of(**ip))
                })
                .map(|(ip, _)| *ip)
                .collect();
            return Some((
                Pool {
                    scope: BanScope::DenseNets,
                    share: dense_share,
                    nets,
                    ips,
                },
                stats,
            ));
        }

        let weight: f64 = rotating.iter().map(|(_, w)| w).sum();
        let max_ip = rotating.iter().map(|(_, w)| *w).fold(0.0, f64::max);
        let rotating_costs: Vec<f64> = rotating
            .iter()
            .filter_map(|(ip, _)| self.ips.get(ip))
            .map(cost_of)
            .collect();
        let rotating_cost = (
            rotating_costs.iter().sum(),
            rotating_costs.iter().copied().fold(0.0, f64::max),
        );
        let rotating_share = share(rotating_cost.0, weight);
        if qualifies(
            rotating.len(),
            weight,
            max_ip,
            rotating_cost,
            rotating_share,
        ) {
            let mut ips: Vec<IpAddr> = rotating.into_iter().map(|(ip, _)| ip).collect();
            ips.sort_unstable();
            ips.truncate(MAX_BAN_IPS);
            return Some((
                Pool {
                    scope: BanScope::RotatingIps,
                    share: rotating_share,
                    nets: Vec::new(),
                    ips,
                },
                stats,
            ));
        }
        None
    }

    fn top_user_agents(&self, now: u64, tau_ms: u64, n: usize) -> Vec<Arc<str>> {
        let mut uas: Vec<(f64, &Arc<str>)> = self
            .user_agents
            .values()
            .filter_map(|(d, name)| Some((d.get(now, tau_ms), name.as_ref()?)))
            .collect();
        uas.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
        uas.into_iter()
            .take(n)
            .map(|(_, name)| Arc::clone(name))
            .collect()
    }

    fn prune(&mut self, now: u64, tau_ms: u64) {
        self.ips
            .retain(|_, s| s.weight.get(now, tau_ms) >= PRUNE_WEIGHT);
        for state in self.ips.values_mut() {
            state
                .costs
                .retain(|(_, d)| d.get(now, tau_ms) >= PRUNE_WEIGHT);
        }
        self.costs.retain(|_, d| d.get(now, tau_ms) >= PRUNE_WEIGHT);
        self.nets.retain(|_, d| d.get(now, tau_ms) >= PRUNE_WEIGHT);
        self.user_agents
            .retain(|_, (d, _)| d.get(now, tau_ms) >= PRUNE_WEIGHT);
    }
}

/// `None` if the swarm `key` has no ban in force. Else the bans to hand out: a rotation ban
/// grows with the swarm's addresses that start rotating after it, handed out at most once per
/// [`Config::reclassify_ms`].
fn grow_ban(
    bans: &mut [Ban],
    updates: &mut HashMap<SwarmKey, u64>,
    config: &Config,
    swarm: &Swarm,
    key: &SwarmKey,
    ip: IpAddr,
    now: u64,
) -> Option<Vec<Ban>> {
    let ban = bans
        .iter_mut()
        .find(|b| b.key == *key && b.from_ms <= now && now < b.until_ms)?;
    let rotating = config.min_ua_switch_share.is_some_and(|share| {
        swarm
            .ips
            .get(&ip)
            .is_some_and(|s| Swarm::rotates(s, now, config.tau_ms, share))
    });
    if ban.scope == BanScope::RotatingIps
        && rotating
        && ban.key_ips.len() < MAX_BAN_IPS
        && let Err(at) = ban.key_ips.binary_search(&ip)
    {
        ban.key_ips.splice(at..at, [ip]);
        let last = updates.entry(key.clone()).or_default();
        if now.saturating_sub(*last) >= config.reclassify_ms {
            *last = now;
            return Some(vec![ban.clone()]);
        }
    }
    Some(Vec::new())
}

/// Finds swarms in a stream of requests and bans them. See the crate docs.
#[derive(Debug)]
pub struct Watcher {
    config: Config,
    swarms: HashMap<SwarmKey, Swarm>,
    /// Every address's requests over all swarms, to tell which ones only a swarm uses.
    ip_totals: HashMap<IpAddr, Decayed>,
    bans: Vec<Ban>,
    last_banned: HashMap<SwarmKey, u64>,
    /// Swarms never banned (`Watcher::set_allowed`).
    allowed: Vec<SwarmKey>,
    /// When a rotation ban that grew was last handed out.
    ban_updates: HashMap<SwarmKey, u64>,
    last_prune_ms: u64,
}

impl Watcher {
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            swarms: HashMap::new(),
            ip_totals: HashMap::new(),
            bans: Vec::new(),
            last_banned: HashMap::new(),
            allowed: Vec::new(),
            ban_updates: HashMap::new(),
            last_prune_ms: 0,
        }
    }

    #[must_use]
    pub const fn config(&self) -> &Config {
        &self.config
    }

    /// The swarm a request with `keys` counts toward.
    #[must_use]
    pub fn key(&self, keys: &Keys) -> SwarmKey {
        SwarmKey::of(keys, self.config.key_mode)
    }

    /// The ban in force at `at_ms` that turns away a request from `ip` with `key`, if any.
    /// Requests with an API key are never banned.
    #[must_use]
    pub fn banned(&self, at_ms: u64, ip: IpAddr, keyed: bool, key: &SwarmKey) -> Option<&Ban> {
        if keyed {
            return None;
        }
        self.bans
            .iter()
            .find(|ban| ban.from_ms <= at_ms && at_ms < ban.until_ms && ban.matches(ip, key))
    }

    /// The bans in force or not yet pruned.
    #[must_use]
    pub fn bans(&self) -> &[Ban] {
        &self.bans
    }

    /// Replaces the bans with `bans` (the shared list, which an operator may have edited), and
    /// remembers when each swarm was last banned.
    pub fn set_bans(&mut self, bans: Vec<Ban>) {
        for ban in &bans {
            let at = self.last_banned.entry(ban.key.clone()).or_default();
            *at = (*at).max(ban.from_ms);
        }
        self.bans = bans;
    }

    /// Swarms that are never banned.
    pub fn set_allowed(&mut self, allowed: Vec<SwarmKey>) {
        self.allowed = allowed;
    }

    /// The statistics of the swarm `key` at `now_ms`.
    #[must_use]
    pub fn stats(&self, key: &SwarmKey, now_ms: u64) -> Option<SwarmStats> {
        let swarm = self.swarms.get(key)?;
        Some(swarm.analyze(now_ms, &self.config).stats)
    }

    /// Swarms tracked right now.
    #[must_use]
    pub fn swarm_count(&self) -> usize {
        self.swarms.len()
    }

    /// Records a request and returns the bans it made or grew (a grown ban keeps its `key` and
    /// `from_ms`; store it in place of the old one). Events should come in about time order;
    /// slightly late ones count as current.
    pub fn observe(&mut self, event: &Event) -> Vec<Ban> {
        if event.keyed {
            return Vec::new();
        }
        let now = event.at_ms;
        self.prune(now);
        let tau = self.config.tau_ms;
        self.ip_totals
            .entry(event.ip)
            .or_default()
            .add(now, 1.0, tau);

        let key = self.key(&event.keys);
        let swarm = self.swarms.entry(key.clone()).or_default();
        swarm.record(event, tau);

        if let Some(grown) = grow_ban(
            &mut self.bans,
            &mut self.ban_updates,
            &self.config,
            swarm,
            &key,
            event.ip,
            now,
        ) {
            return grown;
        }
        if self.allowed.contains(&key) {
            return Vec::new();
        }
        if swarm
            .last_classified_ms
            .is_some_and(|at| now.saturating_sub(at) < self.config.reclassify_ms)
        {
            return Vec::new();
        }
        let Some((_, bucket, quota, used)) = swarm.over_limit(now, self.config.over_limit) else {
            return Vec::new();
        };
        swarm.last_classified_ms = Some(now);
        #[expect(clippy::cast_precision_loss, reason = "exact below 2^52 units")]
        let (used_f, needed) = (used as f64, self.config.over_limit * quota.limit as f64);
        let Some((pool, stats)) = swarm.pool(now, &self.config, &bucket, used_f, needed) else {
            return Vec::new();
        };

        let ips = self
            .config
            .ip_ban_exclusive
            .map_or_else(Vec::new, |exclusive| {
                let mut ips: Vec<IpAddr> = pool
                    .ips
                    .iter()
                    .filter(|ip| {
                        let (Some(mine), Some(all)) = (swarm.ips.get(ip), self.ip_totals.get(ip))
                        else {
                            return false;
                        };
                        let (mine, all) = (mine.weight.get(now, tau), all.get(now, tau));
                        mine >= self.config.ip_ban_min_weight && mine >= exclusive * all
                    })
                    .copied()
                    .collect();
                ips.sort_unstable();
                ips
            });
        let key_ips = match pool.scope {
            BanScope::DenseNets => Vec::new(),
            BanScope::RotatingIps => pool.ips,
        };
        let top_user_agents = swarm.top_user_agents(now, tau, 5);
        let repeat = self
            .last_banned
            .get(&key)
            .is_some_and(|at| now.saturating_sub(*at) < self.config.repeat_window_ms);
        let duration = if repeat {
            self.config.repeat_ban_ms
        } else {
            self.config.ban_ms
        };
        let ban = Ban {
            key: key.clone(),
            scope: pool.scope,
            nets: pool.nets,
            key_ips,
            ips,
            from_ms: now,
            until_ms: now.saturating_add(duration),
            repeat,
            reason: BanReason {
                bucket,
                used,
                part_share: pool.share,
                quota,
                stats,
                top_user_agents,
            },
        };
        self.last_banned.insert(key, now);
        self.bans.push(ban.clone());
        vec![ban]
    }

    fn prune(&mut self, now: u64) {
        if now.saturating_sub(self.last_prune_ms) < PRUNE_EVERY_MS {
            return;
        }
        self.last_prune_ms = now;
        let tau = self.config.tau_ms;
        let idle = self.config.idle_ms;
        self.bans.retain(|b| b.until_ms > now);
        let bans = &self.bans;
        self.ban_updates
            .retain(|key, _| bans.iter().any(|b| b.key == *key));
        self.swarms
            .retain(|_, s| now.saturating_sub(s.last_seen_ms) < idle);
        for swarm in self.swarms.values_mut() {
            swarm.prune(now, tau);
        }
        self.ip_totals
            .retain(|_, d| d.get(now, tau) >= PRUNE_WEIGHT);
        let window = self.config.repeat_window_ms;
        self.last_banned
            .retain(|_, at| now.saturating_sub(*at) < window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUOTA: IpQuota = IpQuota {
        limit: 500,
        period_ms: 60 * 60_000,
    };

    fn event(at_ms: u64, ip: IpAddr, site: Option<&str>, ua: &str, cost: u64) -> Event {
        Event {
            at_ms,
            ip,
            keyed: false,
            keys: Keys {
                site: site.map(Into::into),
                headers: 7,
                user_agent: ua.into(),
                shape: 1,
            },
            charges: vec![Charge {
                bucket: "b".into(),
                cost,
                ip_quotas: Arc::new([QUOTA]),
            }],
        }
    }

    fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::from([a, b, c, d])
    }

    /// 200 addresses in two /16s, each well under the quota, together far over it.
    fn pool(watcher: &mut Watcher, site: Option<&str>, start_ms: u64) -> Vec<Ban> {
        let mut bans = Vec::new();
        for round in 0..8u64 {
            for i in 0..200u8 {
                let at = start_ms + round * 60_000 + u64::from(i) * 100;
                let addr = ip(43, 172 + i % 2, i, 1);
                bans.extend(watcher.observe(&event(at, addr, site, "browser", 1)));
            }
        }
        bans
    }

    /// 1000 real users over hundreds of networks, a third on IPv6, each with one browser.
    fn crowd(watcher: &mut Watcher, site: &str, rounds: u64) -> Vec<Ban> {
        let mut bans = Vec::new();
        for round in 0..rounds {
            for i in 0..1000u32 {
                let at = round * 60_000 + u64::from(i) * 20;
                let [_, b, c, d] = i.to_be_bytes();
                let addr: IpAddr = if i % 3 == 0 {
                    format!("2a01:{:x}::{:x}", i % 500, i).parse().unwrap()
                } else {
                    ip(10 + c % 200, b ^ d, d, 7)
                };
                bans.extend(watcher.observe(&event(
                    at,
                    addr,
                    Some(site),
                    &format!("browser{}", i % 7),
                    1,
                )));
            }
        }
        bans
    }

    #[test]
    fn bans_a_pool_over_twice_the_limit() {
        let mut watcher = Watcher::new(Config::default());
        let bans = pool(&mut watcher, Some("farm.example"), 0);
        assert_eq!(bans.len(), 1);
        let ban = &bans[0];
        assert_eq!(ban.key, SwarmKey::Site("farm.example".into()));
        assert_eq!(ban.scope, BanScope::DenseNets);
        assert_eq!(ban.nets.len(), 2);
        assert!(ban.reason.used > 1000);
        assert!(!ban.repeat);
        assert!(ban.ips.is_empty(), "no address bans by default");
        let key = SwarmKey::Site("farm.example".into());
        let at = ban.from_ms + 1;
        assert!(
            watcher
                .banned(at, ip(43, 172, 99, 9), false, &key)
                .is_some()
        );
        // Same site from elsewhere, other sites, and API keys pass.
        assert!(watcher.banned(at, ip(81, 1, 2, 3), false, &key).is_none());
        let other = SwarmKey::Site("other.example".into());
        assert!(
            watcher
                .banned(at, ip(43, 172, 99, 9), false, &other)
                .is_none()
        );
        assert!(watcher.banned(at, ip(43, 172, 0, 1), true, &key).is_none());
        // Expired after an hour.
        assert!(
            watcher
                .banned(ban.until_ms, ip(43, 172, 99, 9), false, &key)
                .is_none()
        );
    }

    #[test]
    fn exclusive_addresses_are_banned_whatever_their_key() {
        let config = Config {
            ip_ban_exclusive: Some(0.95),
            ..Config::default()
        };
        let mut watcher = Watcher::new(config);
        let ban = pool(&mut watcher, Some("farm.example"), 0).remove(0);
        assert_eq!(ban.ips.len(), 200);
        let other = SwarmKey::Site("other.example".into());
        assert!(
            watcher
                .banned(ban.from_ms + 1, ip(43, 172, 0, 1), false, &other)
                .is_some()
        );
    }

    #[test]
    fn repeat_bans_last_longer() {
        let mut watcher = Watcher::new(Config::default());
        let first = pool(&mut watcher, None, 0).remove(0);
        let second = pool(&mut watcher, None, first.until_ms).remove(0);
        assert!(second.repeat);
        assert_eq!(
            second.until_ms - second.from_ms,
            Config::default().repeat_ban_ms
        );
    }

    #[test]
    fn allowed_swarms_are_not_banned() {
        let mut watcher = Watcher::new(Config::default());
        watcher.set_allowed(vec![SwarmKey::Site("partner.example".into())]);
        assert_eq!(pool(&mut watcher, Some("partner.example"), 0), []);
    }

    #[test]
    fn a_crowd_of_real_users_is_not_a_pool() {
        let mut watcher = Watcher::new(Config::default());
        assert_eq!(crowd(&mut watcher, "overlay", 3), []);
    }

    #[test]
    fn a_pool_spoofing_a_crowds_site_is_banned_on_its_networks_only() {
        let mut watcher = Watcher::new(Config::default());
        let mut bans = crowd(&mut watcher, "overlay", 1);
        bans.extend(pool(&mut watcher, Some("overlay"), 60_000));
        assert_eq!(bans.len(), 1);
        let ban = &bans[0];
        assert_eq!(ban.nets.len(), 2);
        assert!(
            ban.nets
                .iter()
                .all(|n| matches!(n, Net::V4([43, 172 | 173])))
        );
    }

    #[test]
    fn rotating_addresses_are_a_pool_even_when_spread() {
        let mut watcher = Watcher::new(Config::default());
        let mut bans = Vec::new();
        // 300 addresses in 300 networks, each switching user agent on every request.
        for round in 0..20u64 {
            for i in 0..300u32 {
                let at = round * 30_000 + u64::from(i) * 50;
                let [_, _, c, d] = i.to_be_bytes();
                let addr = ip(20 + d % 200, c ^ d, 1, 1);
                let ua = format!("ua{}", (round + u64::from(i)) % 40);
                bans.extend(watcher.observe(&event(at, addr, Some("spread.example"), &ua, 2)));
            }
        }
        assert_eq!(bans[0].scope, BanScope::RotatingIps);
        assert!(
            bans.iter()
                .all(|b| b.key == bans[0].key && b.from_ms == bans[0].from_ms)
        );
        // Addresses that started rotating after the ban were added to it.
        assert!(watcher.bans()[0].key_ips.len() >= 280);
        assert_eq!(watcher.bans().len(), 1);
    }

    /// The 2026-12-15 false positive: a crowd of tools' users, IPv6 ones in a few big ISP /32s,
    /// with rare charges on a quota of 2 per hour.
    #[test]
    fn rare_charges_of_a_big_crowd_are_no_pool() {
        let tiny = IpQuota {
            limit: 2,
            period_ms: 60 * 60_000,
        };
        let isps = [0x2600_u16, 0x2601, 0x2606, 0x2a01];
        let mut watcher = Watcher::new(Config::default());
        for i in 0..60_000u32 {
            let user = i % 3000;
            let [_, _, c, d] = user.to_be_bytes();
            let addr: IpAddr = if user % 3 == 0 {
                let isp = isps[usize::try_from(user % 4).unwrap()];
                IpAddr::from([isp, 0x1700, u16::try_from(user).unwrap(), 0, 0, 0, 0, 1])
            } else {
                ip(20 + d % 200, c ^ d, d, 9)
            };
            let mut e = event(u64::from(i) * 30, addr, None, "tool/1.0", 1);
            e.charges = if i % 50 == 0 {
                vec![Charge {
                    bucket: "salts".into(),
                    cost: 1,
                    ip_quotas: Arc::new([tiny]),
                }]
            } else {
                Vec::new()
            };
            assert_eq!(watcher.observe(&e), [], "request {i}");
        }
    }

    #[test]
    fn swarm_keys_round_trip() {
        for key in [
            SwarmKey::Site("a.example".into()),
            SwarmKey::Headers(0x00ab_cdef_0123_4567),
        ] {
            assert_eq!(key.to_string().parse::<SwarmKey>(), Ok(key));
        }
        "nope".parse::<SwarmKey>().unwrap_err();
    }

    #[test]
    fn under_twice_the_limit_is_left_alone() {
        let mut watcher = Watcher::new(Config::default());
        // 950 requests from 190 pool addresses: over the quota, under twice it.
        for i in 0..950u32 {
            let addr = ip(43, 172, u8::try_from(i % 190).unwrap(), 1);
            let bans = watcher.observe(&event(u64::from(i) * 300, addr, None, "x", 1));
            assert_eq!(bans, []);
        }
    }

    #[test]
    fn one_busy_address_is_not_a_swarm() {
        let mut watcher = Watcher::new(Config::default());
        // 3000 requests, nine in ten from one address, the rest from 30 others.
        for i in 0..3000u32 {
            let addr = if i % 10 == 0 {
                ip(43, 172, u8::try_from(i / 10 % 30).unwrap(), 2)
            } else {
                ip(43, 172, 0, 1)
            };
            let bans = watcher.observe(&event(u64::from(i) * 100, addr, None, "x", 1));
            assert_eq!(bans, []);
        }
    }
}
