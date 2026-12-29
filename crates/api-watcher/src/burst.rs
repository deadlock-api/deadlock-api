//! Finds bursts: callers without an API key that keep several `ClickHouse` queries running at
//! once for minutes while the server is overloaded.
//!
//! The per-IP budgets are sized for an hour, so a script that sweeps thousands of uncached
//! analytics queries can spend one within minutes (2026-12-29: one address ran six queries at a
//! time on `/v1/analytics/item-stats` and stayed within its budget while everyone else's queries
//! timed out).
//!
//! A caller's load is the `ClickHouse` time of its requests per wall time: the queries it keeps
//! running on average. A client that waits for each answer before it sends the next request stays
//! at one however slow the server is, so an overloaded server doesn't make its victims look like
//! the cause.
//!
//! Bans start as narrow as they can be and widen only when that doesn't help:
//! 1. [`BurstScope::Caller`]: one client's requests with one user agent to one endpoint.
//! 2. [`BurstScope::Client`]: all of a client's requests, when it moves its load to another
//!    endpoint or user agent, or spreads it over many.
//! 3. [`BurstScope::Group`]: everyone's requests from one site (or one HTTP stack and user agent)
//!    to one endpoint, for minutes only. It hits innocent users, so it takes an overload that
//!    outlasts the narrow bans and a group that causes a large share of the load.

use core::net::IpAddr;
use std::collections::HashMap;
use std::sync::Arc;

use crate::keys::Keys;
use crate::net::Cidr;
use crate::watcher::{Event, KeyMode, SHARED_EGRESS, SwarmKey};
use crate::window::Decayed;

/// The thresholds of [`Bursts`]. Loads are queries running on average.
///
/// Replaying 2026-12-27 to 29 with the defaults banned scripts only: 57 addresses, which caused 3%
/// of the load during overloads. No group was banned, as the narrow bans were enough. With a
/// caller load of 3 most of that load stayed, and a tool running on dozens of cloud addresses
/// then took a group ban, which a group share of 0.3 missed.
#[derive(Debug, Clone, PartialEq)]
pub struct BurstConfig {
    /// Time constant of the loads.
    pub tau_ms: u64,
    /// Load at which a caller is banned while the server is overloaded.
    pub caller_load: f64,
    /// Load at which a client is banned whatever it calls.
    pub client_load: f64,
    /// Mean CPU pressure (share of the time some task waited for a CPU) above which the server
    /// is overloaded, and the time constant of that mean.
    pub overload_pressure: f64,
    pub pressure_tau_ms: u64,
    /// How long the server must be overloaded without a break before a group is banned.
    pub group_after_ms: u64,
    /// Least share of the whole load, API keys included, a group must cause to be banned.
    pub group_share: f64,
    pub ban_ms: u64,
    /// The ban of a caller or client banned again within [`BurstConfig::repeat_window_ms`].
    pub repeat_ban_ms: u64,
    pub repeat_window_ms: u64,
    pub group_ban_ms: u64,
    /// Addresses many real users share; only a group ban covers them.
    pub shared_egress: Vec<Cidr>,
}

impl Default for BurstConfig {
    fn default() -> Self {
        Self {
            tau_ms: 5 * 60_000,
            caller_load: 2.0,
            client_load: 4.0,
            overload_pressure: 0.35,
            pressure_tau_ms: 60_000,
            group_after_ms: 10 * 60_000,
            group_share: 0.2,
            ban_ms: 60 * 60_000,
            repeat_ban_ms: 24 * 60 * 60_000,
            repeat_window_ms: 7 * 24 * 60 * 60_000,
            group_ban_ms: 10 * 60_000,
            shared_egress: SHARED_EGRESS
                .iter()
                .filter_map(|c| c.parse().ok())
                .collect(),
        }
    }
}

/// Who sends a request: an IPv4 address or IPv6 /64 (one connection has a whole /64 to pick
/// addresses from), and behind Cloudflare Workers' shared address, the worker's zone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Client {
    pub ip: IpAddr,
    pub worker: Option<Arc<str>>,
}

impl Client {
    #[must_use]
    pub fn of(ip: IpAddr, worker: Option<Arc<str>>) -> Self {
        let ip = match ip {
            IpAddr::V4(_) => ip,
            IpAddr::V6(v6) => IpAddr::from((v6.to_bits() & !u128::from(u64::MAX)).to_be_bytes()),
        };
        Self { ip, worker }
    }
}

/// Which requests without an API key a [`BurstBan`] turns away.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BurstScope {
    Caller {
        client: Client,
        user_agent: Arc<str>,
        route: Arc<str>,
    },
    Client(Client),
    Group {
        key: SwarmKey,
        route: Arc<str>,
    },
}

impl BurstScope {
    #[must_use]
    pub fn matches(&self, ip: IpAddr, keys: &Keys) -> bool {
        let is = |client: &Client| *client == Client::of(ip, keys.worker.clone());
        match self {
            Self::Caller {
                client,
                user_agent,
                route,
            } => is(client) && *user_agent == keys.user_agent && *route == keys.route,
            Self::Client(client) => is(client),
            Self::Group { key, route } => *route == keys.route && *key == group_key(keys),
        }
    }

    const fn client(&self) -> Option<&Client> {
        match self {
            Self::Caller { client, .. } | Self::Client(client) => Some(client),
            Self::Group { .. } => None,
        }
    }
}

/// A site, else an HTTP stack with one user agent.
fn group_key(keys: &Keys) -> SwarmKey {
    SwarmKey::of(keys, KeyMode::HeadersUserAgent)
}

/// Turns away the requests in `scope` until `until_ms`.
#[derive(Debug, Clone, PartialEq)]
pub struct BurstBan {
    pub scope: BurstScope,
    pub from_ms: u64,
    pub until_ms: u64,
    /// The same client (or group) was banned before within the repeat window.
    pub repeat: bool,
    /// The banned part's load, the load of all requests, and the CPU pressure at the ban.
    pub load: f64,
    pub total_load: f64,
    pub pressure: f64,
    /// The request that crossed the threshold, to describe a client or group.
    pub user_agent: Arc<str>,
    pub route: Arc<str>,
}

impl BurstBan {
    #[must_use]
    pub const fn in_force(&self, at_ms: u64) -> bool {
        self.from_ms <= at_ms && at_ms < self.until_ms
    }
}

/// Queries running on average, at one request.
struct Loads {
    caller: f64,
    client: f64,
    group: f64,
    total: f64,
}

/// `ClickHouse` milliseconds below which an entry is forgotten.
const PRUNE_BELOW_MS: f64 = 500.0;
const PRUNE_EVERY_MS: u64 = 60_000;

/// Finds bursts in a stream of requests and bans them. See the module docs.
///
/// Pure like [`crate::Watcher`]: [`Bursts::observe`] takes requests and [`Bursts::set_pressure`]
/// readings of the server's CPU pressure, with their timestamps.
#[derive(Debug, Default)]
pub struct Bursts {
    config: BurstConfig,
    callers: HashMap<BurstScope, Decayed>,
    clients: HashMap<Client, Decayed>,
    groups: HashMap<BurstScope, Decayed>,
    total: Decayed,
    pressure: f64,
    pressure_at_ms: u64,
    overloaded_since_ms: Option<u64>,
    /// Expired ones stay for the repeat window.
    bans: Vec<BurstBan>,
    allowed: Vec<SwarmKey>,
    last_prune_ms: u64,
}

impl Bursts {
    #[must_use]
    pub fn new(config: BurstConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    #[must_use]
    pub const fn config(&self) -> &BurstConfig {
        &self.config
    }

    /// The bans of the last [`BurstConfig::repeat_window_ms`], expired ones included.
    #[must_use]
    pub fn bans(&self) -> &[BurstBan] {
        &self.bans
    }

    /// Replaces the bans with the shared list, which an operator may have edited.
    pub fn set_bans(&mut self, bans: Vec<BurstBan>) {
        self.bans = bans;
    }

    /// Sites and header fingerprints that are never banned.
    pub fn set_allowed(&mut self, allowed: Vec<SwarmKey>) {
        self.allowed = allowed;
    }

    /// Records a reading of the server's CPU pressure (0 to 1).
    pub fn set_pressure(&mut self, now_ms: u64, reading: f64) {
        let elapsed = now_ms.saturating_sub(self.pressure_at_ms);
        #[expect(clippy::cast_precision_loss, reason = "short durations are exact")]
        let keep = (-(elapsed as f64) / self.config.pressure_tau_ms.max(1) as f64).exp();
        self.pressure = self.pressure * keep + reading * (1.0 - keep);
        self.pressure_at_ms = now_ms;
        if self.pressure > self.config.overload_pressure {
            self.overloaded_since_ms.get_or_insert(now_ms);
        } else {
            self.overloaded_since_ms = None;
        }
    }

    /// The decayed `ClickHouse` time as queries running on average.
    fn load(&self, time: Decayed, now: u64) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "minutes in ms are exact")]
        let tau = self.config.tau_ms.max(1) as f64;
        time.get(now, self.config.tau_ms) / tau
    }

    /// Records a request and returns the ban it caused, if any.
    pub fn observe(&mut self, event: &Event) -> Option<BurstBan> {
        // Cached answers, and requests that a ban turned away.
        if event.ch_ms == 0 {
            return None;
        }
        let now = event.at_ms;
        self.prune(now);
        let tau = self.config.tau_ms;
        #[expect(
            clippy::cast_precision_loss,
            reason = "query times are far below 2^52 ms"
        )]
        let time = event.ch_ms as f64;
        self.total.add(now, time, tau);
        if event.keyed {
            return None;
        }
        let keys = &event.keys;
        let client = Client::of(event.ip, keys.worker.clone());
        let caller = BurstScope::Caller {
            client: client.clone(),
            user_agent: Arc::clone(&keys.user_agent),
            route: Arc::clone(&keys.route),
        };
        let group = BurstScope::Group {
            key: group_key(keys),
            route: Arc::clone(&keys.route),
        };
        let add = |sum: &mut Decayed| {
            sum.add(now, time, tau);
            *sum
        };
        let caller_time = add(self.callers.entry(caller.clone()).or_default());
        let client_time = add(self.clients.entry(client.clone()).or_default());
        let group_time = add(self.groups.entry(group.clone()).or_default());

        let overloaded_since = self.overloaded_since_ms?;
        if self
            .allowed
            .iter()
            .any(|key| *key == SwarmKey::of(keys, KeyMode::Headers) || *key == group_key(keys))
            // A request that was already running when its ban began.
            || self
                .bans
                .iter()
                .any(|b| b.in_force(now) && b.scope.matches(event.ip, keys))
        {
            return None;
        }

        let shared = self
            .config
            .shared_egress
            .iter()
            .any(|c| c.contains(event.ip));
        let loads = Loads {
            caller: self.load(caller_time, now),
            client: self.load(client_time, now),
            group: self.load(group_time, now),
            total: self.load(self.total, now),
        };
        let overloaded_ms = now.saturating_sub(overloaded_since);
        let (scope, load) = if let Some(found) = self
            .client_scope(now, &caller, &client, &loads)
            .filter(|_| !shared)
        {
            found
        } else if self.group_qualifies(overloaded_ms, &loads) {
            (group.clone(), loads.group)
        } else {
            return None;
        };

        // What is banned no longer counts toward the wider scopes.
        let banned_time = match &scope {
            BurstScope::Caller { .. } => caller_time.get(now, tau),
            BurstScope::Client(_) => client_time.get(now, tau),
            BurstScope::Group { .. } => 0.0,
        };
        if let Some(sum) = self.clients.get_mut(&client) {
            sum.add(now, -banned_time, tau);
        }
        // Of a client ban, only the part of this call is known to be the group's.
        if let Some(sum) = self.groups.get_mut(&group) {
            sum.add(now, -banned_time.min(caller_time.get(now, tau)), tau);
        }

        let repeat = self.is_repeat(now, &scope);
        let duration = match (&scope, repeat) {
            (BurstScope::Group { .. }, _) => self.config.group_ban_ms,
            (_, true) => self.config.repeat_ban_ms,
            (_, false) => self.config.ban_ms,
        };
        let ban = BurstBan {
            scope,
            from_ms: now,
            until_ms: now.saturating_add(duration),
            repeat,
            load,
            total_load: loads.total,
            pressure: self.pressure,
            user_agent: Arc::clone(&keys.user_agent),
            route: Arc::clone(&keys.route),
        };
        self.bans.push(ban.clone());
        Some(ban)
    }

    /// The narrowest ban that stops `client`, and the load it stops, if it causes too much.
    fn client_scope(
        &self,
        now: u64,
        caller: &BurstScope,
        client: &Client,
        loads: &Loads,
    ) -> Option<(BurstScope, f64)> {
        let whole = || (BurstScope::Client(client.clone()), loads.client);
        if loads.caller >= self.config.caller_load {
            // A client already banned on another call moved its load here.
            let moved = self
                .bans
                .iter()
                .any(|b| b.in_force(now) && b.scope.client() == Some(client));
            return Some(if moved {
                whole()
            } else {
                (caller.clone(), loads.caller)
            });
        }
        (loads.client >= self.config.client_load).then(whole)
    }

    /// Whether the overload outlasted the narrow bans and the group is a main cause of it.
    fn group_qualifies(&self, overloaded_ms: u64, loads: &Loads) -> bool {
        overloaded_ms >= self.config.group_after_ms
            && loads.group >= self.config.caller_load
            && loads.group >= self.config.group_share * loads.total
    }

    /// Whether the client (or group) of `scope` was banned before. Widening a first ban in force
    /// is not a repeat.
    fn is_repeat(&self, now: u64, scope: &BurstScope) -> bool {
        let same = |b: &&BurstBan| {
            scope
                .client()
                .map_or_else(|| b.scope == *scope, |c| b.scope.client() == Some(c))
        };
        let mut before = self.bans.iter().filter(same).peekable();
        before.peek().is_some() && !before.any(|b| b.in_force(now) && !b.repeat)
    }

    fn prune(&mut self, now: u64) {
        if now.saturating_sub(self.last_prune_ms) < PRUNE_EVERY_MS {
            return;
        }
        self.last_prune_ms = now;
        let tau = self.config.tau_ms;
        let keep = |sum: &Decayed| sum.get(now, tau) >= PRUNE_BELOW_MS;
        self.callers.retain(|_, sum| keep(sum));
        self.clients.retain(|_, sum| keep(sum));
        self.groups.retain(|_, sum| keep(sum));
        let window = self.config.repeat_window_ms;
        self.bans
            .retain(|b| now.saturating_sub(b.from_ms) < window || b.in_force(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: u64 = 1_000;
    const MIN: u64 = 60 * SEC;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn keys(ua: &str, route: &str, site: Option<&str>) -> Keys {
        Keys {
            site: site.map(Into::into),
            headers: 7,
            user_agent: ua.into(),
            route: route.into(),
            ..Keys::default()
        }
    }

    fn event(at_ms: u64, addr: &str, keys: &Keys, ch_ms: u64) -> Event {
        Event {
            at_ms,
            ip: ip(addr),
            keyed: false,
            keys: keys.clone(),
            charges: Vec::new(),
            ch_ms,
        }
    }

    /// Sends `parallel` seconds of `ClickHouse` time per second over `secs`, unless banned.
    fn send(
        bursts: &mut Bursts,
        from_ms: u64,
        secs: u64,
        addr: &str,
        keys: &Keys,
        parallel: u64,
    ) -> Vec<BurstBan> {
        (0..secs)
            .filter_map(|s| {
                let at = from_ms + s * SEC;
                let banned = bursts
                    .bans()
                    .iter()
                    .any(|b| b.in_force(at) && b.scope.matches(ip(addr), keys));
                bursts.observe(&event(
                    at,
                    addr,
                    keys,
                    if banned { 0 } else { parallel * SEC },
                ))
            })
            .collect()
    }

    fn overloaded() -> Bursts {
        let mut bursts = Bursts::new(BurstConfig::default());
        bursts.set_pressure(MIN, 0.9);
        bursts
    }

    #[test]
    fn bans_only_the_call_that_bursts() {
        let mut bursts = overloaded();
        let sweep = keys("node", "/item-stats", None);
        let bans = send(&mut bursts, MIN, 600, "1.2.3.4", &sweep, 6);
        assert_eq!(bans.len(), 1);
        let ban = &bans[0];
        assert!(matches!(ban.scope, BurstScope::Caller { .. }));
        assert!(!ban.repeat);
        assert!(ban.from_ms < 4 * MIN, "banned within three minutes");
        assert_eq!(ban.until_ms - ban.from_ms, 60 * MIN);
        let hit = |addr: &str, keys: &Keys| ban.scope.matches(ip(addr), keys);
        assert!(hit("1.2.3.4", &sweep));
        // The same tool elsewhere, and the address's other tools and calls, pass.
        assert!(!hit("5.6.7.8", &sweep));
        assert!(!hit("1.2.3.4", &keys("Firefox", "/item-stats", None)));
        assert!(!hit("1.2.3.4", &keys("node", "/hero-stats", None)));
    }

    #[test]
    fn one_request_at_a_time_is_never_a_burst() {
        let mut bursts = overloaded();
        let k = keys("node", "/item-stats", None);
        // An hour of 20 s queries back to back, next to a load that keeps it from being most.
        for i in 0..180 {
            let at = MIN + i * 20 * SEC;
            let mut other = event(at, "9.9.9.9", &k, 200 * SEC);
            other.keyed = true;
            assert_eq!(bursts.observe(&other), None, "API keys are never banned");
            assert_eq!(bursts.observe(&event(at, "1.2.3.4", &k, 20 * SEC)), None);
        }
    }

    #[test]
    fn bans_nobody_while_the_server_keeps_up() {
        let mut bursts = Bursts::new(BurstConfig::default());
        bursts.set_pressure(MIN, 0.2);
        let k = keys("node", "/item-stats", None);
        assert_eq!(send(&mut bursts, MIN, 600, "1.2.3.4", &k, 6), []);
        // Overloaded now: the next request is enough.
        bursts.set_pressure(20 * MIN, 0.9);
        assert_eq!(send(&mut bursts, 11 * MIN, 1, "1.2.3.4", &k, 6).len(), 1);
    }

    #[test]
    fn widens_to_the_client_that_moves_its_load() {
        let mut bursts = overloaded();
        let first = send(&mut bursts, MIN, 300, "1.2.3.4", &keys("a", "/x", None), 6);
        assert_eq!(first.len(), 1);
        let second = send(
            &mut bursts,
            6 * MIN,
            300,
            "1.2.3.4",
            &keys("a", "/y", None),
            6,
        );
        assert_eq!(second.len(), 1);
        assert!(matches!(second[0].scope, BurstScope::Client(_)));
        assert!(!second[0].repeat, "widening is not a repeat");
        assert!(
            second[0]
                .scope
                .matches(ip("1.2.3.4"), &keys("b", "/z", None))
        );
    }

    #[test]
    fn bans_a_client_that_rotates_user_agents() {
        let mut bursts = overloaded();
        let mut bans = Vec::new();
        for s in 0..600 {
            let k = keys(&format!("ua{}", s % 50), "/x", None);
            bans.extend(bursts.observe(&event(MIN + s * SEC, "1.2.3.4", &k, 8 * SEC)));
        }
        assert_eq!(bans.len(), 1);
        assert!(matches!(bans[0].scope, BurstScope::Client(_)));
    }

    #[test]
    fn a_repeat_gets_the_longer_ban() {
        let mut bursts = overloaded();
        let k = keys("node", "/x", None);
        assert_eq!(send(&mut bursts, MIN, 300, "1.2.3.4", &k, 6).len(), 1);
        let again = send(&mut bursts, 120 * MIN, 300, "1.2.3.4", &k, 6);
        assert_eq!(again.len(), 1);
        assert!(again[0].repeat);
        assert_eq!(again[0].until_ms - again[0].from_ms, 24 * 60 * MIN);
    }

    #[test]
    fn tells_workers_on_one_address_apart() {
        let mut bursts = overloaded();
        let zone = |z: &str| Keys {
            worker: Some(z.into()),
            ..keys("", "/x", None)
        };
        let bans = send(
            &mut bursts,
            MIN,
            300,
            "2a06:98c0:3600::103",
            &zone("a.com"),
            6,
        );
        assert_eq!(bans.len(), 1);
        assert!(
            !bans[0]
                .scope
                .matches(ip("2a06:98c0:3600::103"), &zone("b.com"))
        );
    }

    #[test]
    fn an_ipv6_client_is_its_64() {
        let mut bursts = overloaded();
        let k = keys("node", "/x", None);
        let mut bans = Vec::new();
        for s in 0..300 {
            let addr = format!("2001:db8:1:2::{s:x}");
            bans.extend(bursts.observe(&event(MIN + s * SEC, &addr, &k, 6 * SEC)));
        }
        assert_eq!(bans.len(), 1);
        assert!(bans[0].scope.matches(ip("2001:db8:1:2:ffff::9"), &k));
        assert!(!bans[0].scope.matches(ip("2001:db8:1:3::9"), &k));
    }

    /// 100 addresses that each stay far below a caller's limit.
    fn crowd(bursts: &mut Bursts, minutes: u64, site: Option<&str>) -> Vec<BurstBan> {
        let k = keys("node", "/x", site);
        (0..minutes * 60)
            .filter_map(|s| {
                let addr = format!("10.0.0.{}", s % 100);
                bursts.observe(&event(MIN + s * SEC, &addr, &k, 20 * SEC))
            })
            .collect()
    }

    #[test]
    fn bans_a_group_only_after_a_long_overload() {
        let mut bursts = overloaded();
        assert_eq!(crowd(&mut bursts, 9, None), []);
        let mut bursts = overloaded();
        let bans = crowd(&mut bursts, 12, None);
        assert_eq!(bans.len(), 1);
        let ban = &bans[0];
        assert!(matches!(ban.scope, BurstScope::Group { .. }));
        assert_eq!(ban.until_ms - ban.from_ms, 10 * MIN);
        // Everyone's same calls, but not other tools or endpoints.
        assert!(ban.scope.matches(ip("8.8.8.8"), &keys("node", "/x", None)));
        assert!(!ban.scope.matches(ip("8.8.8.8"), &keys("curl", "/x", None)));
        assert!(!ban.scope.matches(ip("8.8.8.8"), &keys("node", "/y", None)));
    }

    #[test]
    fn allowed_sites_and_small_shares_are_left_alone() {
        let mut bursts = overloaded();
        bursts.set_allowed(vec![SwarmKey::Site("mine.example".into())]);
        assert_eq!(crowd(&mut bursts, 20, Some("mine.example")), []);

        let mut bursts = overloaded();
        let k = keys("node", "/x", None);
        for s in 0..1200 {
            let at = MIN + s * SEC;
            let mut other = event(at, "9.9.9.9", &k, 120 * SEC);
            other.keyed = true;
            bursts.observe(&other);
            let addr = format!("10.0.0.{}", s % 100);
            assert_eq!(bursts.observe(&event(at, &addr, &k, 20 * SEC)), None);
        }
    }

    #[test]
    fn a_break_in_the_overload_starts_the_group_clock_again() {
        let mut bursts = overloaded();
        crowd(&mut bursts, 9, None);
        bursts.set_pressure(10 * MIN, 0.0);
        bursts.set_pressure(11 * MIN, 1.0);
        let k = keys("node", "/x", None);
        assert_eq!(
            bursts.observe(&event(12 * MIN, "10.0.0.1", &k, 20 * SEC)),
            None
        );
    }
}
