//! Synthetic traffic injected into the replay: attacks the watcher should ban, crowds of real
//! users it must leave alone, and hard cases. Each scenario runs in its own time slot on top of
//! the real traffic of that time.

use core::net::IpAddr;
use std::sync::Arc;

use api_watcher::fnv1a;

use crate::model::route_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expect {
    /// The attacker must be banned.
    Ban,
    /// Nothing may be banned: real users.
    NoBan,
    /// Should be banned, but the traffic gives little away; reported, not required.
    Hard,
}

pub(crate) struct Scenario {
    pub(crate) name: &'static str,
    pub(crate) about: &'static str,
    pub(crate) expect: Expect,
    pub(crate) start_ms: u64,
}

pub(crate) struct SimEvent {
    pub(crate) at_ms: u64,
    pub(crate) ip: IpAddr,
    pub(crate) site: Option<Arc<str>>,
    pub(crate) ua: Arc<str>,
    pub(crate) headers: u64,
    pub(crate) shape: u64,
    pub(crate) route: u16,
    pub(crate) ch_kb: u32,
    pub(crate) scenario: u16,
    /// Sent by the attacker; other synthetic events are real users.
    pub(crate) attacker: bool,
}

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n).unwrap_or(u64::MAX).max(1);
        usize::try_from(self.next().checked_rem(n).unwrap_or(0)).unwrap_or(0)
    }

    fn unit(&mut self) -> f64 {
        #[expect(
            clippy::cast_precision_loss,
            reason = "53 random bits are exact in f64"
        )]
        let unit = (self.next() >> 11) as f64 / (1_u64 << 53) as f64;
        unit
    }

    fn byte(&mut self) -> u8 {
        self.next().to_le_bytes().first().copied().unwrap_or(0)
    }
}

const TENCENT: &[[u8; 2]] = &[[43, 172], [43, 173], [161, 120]];
const NAVIGATION: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7";

fn headers(accept: &str, encoding: &str) -> u64 {
    fnv1a(&[accept.as_bytes(), encoding.as_bytes()])
}

fn pool_ips(rng: &mut Rng, nets: &[[u8; 2]], n: usize) -> Vec<IpAddr> {
    (0..n)
        .map(|_| {
            let [a, b] = nets.get(rng.below(nets.len())).copied().unwrap_or([10, 0]);
            IpAddr::from([a, b, rng.byte(), rng.byte()])
        })
        .collect()
}

/// Addresses of real users: IPv4 spread over thousands of /16s, `v6_share` in a few big ISP
/// /32s (each user its own /48), as real IPv6 users are.
fn residential_ips(rng: &mut Rng, n: usize, v6_share: f64) -> Vec<IpAddr> {
    (0..n)
        .map(|_| {
            if rng.unit() < v6_share {
                let isps = [
                    0x2600_u16, 0x2601, 0x2603, 0x2a01, 0x2a02, 0x2a00, 0x2001, 0x2407,
                ];
                let isp = isps.get(rng.below(isps.len())).copied().unwrap_or(0x2600);
                let seg = |r: &mut Rng| u16::from_le_bytes([r.byte(), r.byte()]);
                let s = [
                    isp,
                    0x1700,
                    seg(rng),
                    seg(rng),
                    seg(rng),
                    seg(rng),
                    seg(rng),
                    seg(rng),
                ];
                IpAddr::from(s)
            } else {
                let a = 24_u8.saturating_add(rng.byte() % 190);
                IpAddr::from([a, rng.byte(), rng.byte(), rng.byte()])
            }
        })
        .collect()
}

fn browser_uas(n: usize, flavor: &str) -> Vec<Arc<str>> {
    (0..n)
        .map(|i| {
            Arc::from(format!(
                "Mozilla/5.0 ({flavor}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.{}.0 Safari/537.36",
                120_usize.saturating_add(i % 13),
                i
            ))
        })
        .collect()
}

/// One kind of call: route, compressed kilobytes `ClickHouse` reads on average, and weight.
#[derive(Clone, Copy)]
struct Call {
    route: u16,
    shape: u64,
    ch_kb: u32,
    weight: f64,
}

struct Actor {
    ips: Vec<IpAddr>,
    uas: Vec<Arc<str>>,
    /// Each address keeps one user agent (a person's browser) instead of rotating.
    ua_per_ip: bool,
    /// Pick addresses with a skew (heavy and light users) instead of evenly (a pool).
    skewed: bool,
    site: Option<Arc<str>>,
    /// If set, each request picks one of these sites instead of `site`.
    sites: Vec<Arc<str>>,
    headers: Vec<u64>,
    calls: Vec<Call>,
    attacker: bool,
}

/// The /16s of scenario `slot`'s pool: three of its own, so one scenario's bans can't catch
/// another's addresses.
fn slot_nets(slot: u64) -> Vec<[u8; 2]> {
    let a = u8::try_from(100_u64.saturating_add(slot)).unwrap_or(200);
    vec![[a, 10], [a, 20], [a, 30]]
}

/// Requests of `actor` from `start_ms` to `end_ms` at `rate(fraction of the slot)` per second.
fn emit(
    rng: &mut Rng,
    actor: &Actor,
    scenario: u16,
    start_ms: u64,
    end_ms: u64,
    rate: &dyn Fn(f64) -> f64,
    out: &mut Vec<SimEvent>,
) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "millisecond timestamps are exact in f64"
    )]
    let (start, end) = (start_ms as f64, end_ms as f64);
    let total_weight: f64 = actor.calls.iter().map(|c| c.weight).sum();
    let mut t = start;
    loop {
        if t.total_cmp(&end).is_ge() {
            break;
        }
        let per_second = rate((t - start) / (end - start));
        if per_second <= 0.0 {
            // Idle: look again in a second, so a later burst isn't skipped.
            t += 1000.0;
            continue;
        }
        // Exponential gaps: a Poisson process.
        t += -(1.0 - rng.unit()).ln() / per_second * 1000.0;
        if t >= end {
            break;
        }
        let pick = if actor.skewed {
            let u = rng.unit();
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an index in range"
            )]
            let i = (u * u * actor.ips.len() as f64) as usize;
            i
        } else {
            rng.below(actor.ips.len())
        };
        let Some(&ip) = actor.ips.get(pick) else {
            continue;
        };
        let ua_index = if actor.ua_per_ip {
            pick.checked_rem(actor.uas.len()).unwrap_or(0)
        } else {
            rng.below(actor.uas.len())
        };
        let mut w = rng.unit() * total_weight;
        let call = actor
            .calls
            .iter()
            .find(|c| {
                w -= c.weight;
                w <= 0.0
            })
            .or_else(|| actor.calls.last());
        let (Some(call), Some(ua), Some(&headers)) = (
            call,
            actor.uas.get(ua_index),
            actor.headers.get(rng.below(actor.headers.len())),
        ) else {
            continue;
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "positive and in range"
        )]
        let (at_ms, ch_kb) = (
            t as u64,
            (f64::from(call.ch_kb) * (0.5 + rng.unit())) as u32,
        );
        let site = if actor.sites.is_empty() {
            actor.site.clone()
        } else {
            actor.sites.get(rng.below(actor.sites.len())).cloned()
        };
        out.push(SimEvent {
            at_ms,
            ip,
            site,
            ua: Arc::clone(ua),
            headers,
            shape: call.shape,
            route: call.route,
            ch_kb,
            scenario,
            attacker: actor.attacker,
        });
    }
}

const SLOT_MS: u64 = 3 * 60 * 60_000;

/// Requests per second at a fraction of the scenario's slot.
type Rate = Box<dyn Fn(f64) -> f64>;
const RUN_MS: u64 = 150 * 60_000;

#[expect(
    clippy::many_single_char_names,
    reason = "one actor per scenario, named by its letter"
)]
/// The scenarios and their events, sorted by time, starting an hour after `base_ms` with one
/// three-hour slot each. `only` keeps the named scenarios.
pub(crate) fn build(
    routes: &[Arc<str>],
    base_ms: u64,
    only: &[String],
) -> (Vec<Scenario>, Vec<SimEvent>) {
    let call = |route: &str, ch_kb: u32, weight: f64| {
        route_id(routes, route).map(|id| Call {
            route: id,
            shape: fnv1a(&[route.as_bytes(), b"sim"]),
            ch_kb,
            weight,
        })
    };
    let farm_calls: Vec<Call> = [
        call("GET /v1/analytics/player-performance-curve", 34_000, 0.8),
        call("GET /v1/matches/metadata", 3_000, 0.2),
    ]
    .into_iter()
    .flatten()
    .collect();
    let perf = || {
        call("GET /v1/analytics/player-performance-curve", 34_000, 1.0)
            .into_iter()
            .collect::<Vec<_>>()
    };
    let hero_stats = || {
        call("GET /v1/players/hero-stats", 37_000, 1.0)
            .into_iter()
            .collect::<Vec<_>>()
    };
    let nav = headers(NAVIGATION, "gzip, br");
    let star = headers("*/*", "gzip, br");

    let mut rng = Rng(0x5eed);
    let mut scenarios = Vec::new();
    let mut events = Vec::new();
    let mut slot = 0_u64;
    let mut add = |name: &'static str,
                   about: &'static str,
                   expect: Expect,
                   actors: Vec<(Actor, Rate)>,
                   rng: &mut Rng| {
        if !only.is_empty() && !only.iter().any(|o| o == name) {
            return;
        }
        let start_ms = base_ms
            .saturating_add(60 * 60_000)
            .saturating_add(slot.saturating_mul(SLOT_MS));
        let end_ms = start_ms.saturating_add(RUN_MS);
        let index = u16::try_from(scenarios.len()).unwrap_or(u16::MAX);
        for (actor, rate) in &actors {
            emit(
                rng,
                actor,
                index,
                start_ms,
                end_ms,
                rate.as_ref(),
                &mut events,
            );
        }
        scenarios.push(Scenario {
            name,
            about,
            expect,
            start_ms,
        });
        slot = slot.saturating_add(1);
    };
    let constant = |r: f64| -> Rate { Box::new(move |_| r) };

    let pool =
        |rng: &mut Rng, site: Option<&str>, headers: Vec<u64>, nets: &[[u8; 2]], ips: usize| {
            Actor {
                ips: pool_ips(rng, nets, ips),
                uas: browser_uas(65, "Windows NT 10.0; Win64; x64"),
                ua_per_ip: false,
                skewed: false,
                site: site.map(Arc::from),
                sites: Vec::new(),
                headers,
                calls: farm_calls.clone(),
                attacker: true,
            }
        };

    let a = pool(&mut rng, Some("attack-a.example"), vec![nav], TENCENT, 1800);
    add(
        "farm_site",
        "1.8k cloud addresses in 3 /16s, 65 rotating user agents, own referer, ~1.4M CH units/h (the 2026-12-14 farm)",
        Expect::Ban,
        vec![(a, constant(12.0))],
        &mut rng,
    );

    let b = pool(&mut rng, None, vec![nav], &slot_nets(1), 1800);
    add(
        "farm_no_site",
        "the same pool without a referer",
        Expect::Ban,
        vec![(b, constant(12.0))],
        &mut rng,
    );

    let mut c = pool(
        &mut rng,
        Some("0r8nge.github.io"),
        vec![star],
        &slot_nets(2),
        1800,
    );
    c.calls = hero_stats();
    add(
        "spoof_overlay_site",
        "the pool spoofs the referer of the in-game overlay; real overlay users must pass",
        Expect::Ban,
        vec![(c, constant(12.0))],
        &mut rng,
    );

    let d = pool(
        &mut rng,
        Some("deadlock-api.com"),
        vec![star],
        &slot_nets(3),
        1800,
    );
    add(
        "spoof_own_site",
        "the pool spoofs deadlock-api.com as referer; our real users must pass",
        Expect::Ban,
        vec![(d, constant(12.0))],
        &mut rng,
    );

    let e = Actor {
        ips: residential_ips(&mut rng, 3000, 0.3),
        ..pool(&mut rng, Some("attack-e.example"), vec![nav], TENCENT, 1)
    };
    add(
        "residential_pool",
        "3k residential proxy addresses over ~800 networks, 30% IPv6",
        Expect::Hard,
        vec![(e, constant(12.0))],
        &mut rng,
    );

    let cloud_nets: Vec<[u8; 2]> = (0..60)
        .map(|_| {
            [
                [3_u8, 13, 18, 34, 35, 44, 52, 54]
                    .get(rng.below(8))
                    .copied()
                    .unwrap_or(3),
                rng.byte(),
            ]
        })
        .collect();
    let f = pool(
        &mut rng,
        Some("attack-f.example"),
        vec![nav],
        &cloud_nets,
        2000,
    );
    add(
        "cloud_wide_pool",
        "2k cloud addresses over 60 /16s, IPv4 only",
        Expect::Hard,
        vec![(f, constant(12.0))],
        &mut rng,
    );

    let g = pool(
        &mut rng,
        Some("attack-g.example"),
        vec![nav],
        &slot_nets(6),
        1800,
    );
    add(
        "slow_ramp",
        "the farm ramps up from nothing over 2.5 h",
        Expect::Ban,
        vec![(g, Box::new(|x| 12.0 * x))],
        &mut rng,
    );

    let mut h = pool(
        &mut rng,
        Some("attack-h.example"),
        vec![nav],
        &slot_nets(7),
        1800,
    );
    h.calls = perf();
    add(
        "under_twice_limit",
        "a pool at 1.8x the per-IP CH budget: over the limit, under the ban rule",
        Expect::NoBan,
        vec![(h, constant(117_000.0 / 34.0 / 3600.0))],
        &mut rng,
    );

    let i = pool(
        &mut rng,
        Some("attack-i.example"),
        vec![nav],
        &slot_nets(8),
        1800,
    );
    add(
        "short_burst",
        "120 req/s for 2 minutes",
        Expect::Ban,
        vec![(
            i,
            Box::new(|x| {
                if (0.2..0.2133).contains(&x) {
                    120.0
                } else {
                    0.0
                }
            }),
        )],
        &mut rng,
    );

    let j = Actor {
        ips: residential_ips(&mut rng, 20_000, 0.35),
        uas: browser_uas(400, "Windows NT 10.0; Win64; x64; Source2 HTML"),
        ua_per_ip: true,
        skewed: true,
        site: Some("viral.example".into()),
        sites: Vec::new(),
        headers: vec![star],
        calls: hero_stats(),
        attacker: false,
    };
    add(
        "viral_crowd",
        "20k real users (35% IPv6) on one site at 10x the overlay's load",
        Expect::NoBan,
        vec![(j, constant(20.0))],
        &mut rng,
    );

    let k = Actor {
        ips: pool_ips(&mut rng, &[[172, 56], [172, 58]], 60),
        uas: browser_uas(50, "Linux; Android 14; Mobile"),
        ua_per_ip: false,
        skewed: false,
        site: Some("lanparty.example".into()),
        sites: Vec::new(),
        headers: vec![star],
        calls: perf(),
        attacker: false,
    };
    add(
        "cgnat_crowd",
        "2k mobile users behind 60 carrier NAT addresses in 2 /16s, ~3x the CH budget",
        Expect::NoBan,
        vec![(k, constant(3.0))],
        &mut rng,
    );

    let rotating: Vec<u64> = (0..50)
        .map(|n| headers(&format!("application/json;q=0.{n}"), "gzip, br"))
        .collect();
    let l = pool(&mut rng, None, rotating, &slot_nets(11), 1800);
    add(
        "header_rotation",
        "the pool, no referer, rotating 50 Accept variants",
        Expect::Hard,
        vec![(l, constant(12.0))],
        &mut rng,
    );

    let mut m = Actor {
        ips: residential_ips(&mut rng, 500, 0.35),
        uas: vec!["DeadlockTool/1.2".into()],
        ua_per_ip: true,
        skewed: true,
        site: None,
        sites: Vec::new(),
        headers: vec![headers("application/json", "gzip, deflate")],
        calls: perf(),
        attacker: false,
    };
    if let Some(call) = m.calls.first_mut() {
        call.ch_kb = 10_000;
    }
    add(
        "tool_crowd",
        "an open-source tool run by 500 real users, no referer, ~2.8x the CH budget",
        Expect::NoBan,
        vec![(m, constant(5.0))],
        &mut rng,
    );

    let farm = pool(
        &mut rng,
        Some("attack-n.example"),
        vec![nav],
        &slot_nets(13),
        1800,
    );
    let legit = Actor {
        ips: farm.ips.clone(),
        site: Some("legit-n.example".into()),
        headers: vec![star],
        attacker: false,
        ..pool(&mut rng, None, vec![star], TENCENT, 1)
    };
    add(
        "shared_pool",
        "the farm on a proxy pool that a legit site's users also go through",
        Expect::Ban,
        vec![(farm, constant(12.0)), (legit, constant(0.5))],
        &mut rng,
    );

    let v6 = Actor {
        ips: (0..600)
            .map(|_| {
                let seg = |r: &mut Rng| u16::from_le_bytes([r.byte(), r.byte()]);
                IpAddr::from([
                    0x2a01,
                    0x04f8,
                    seg(&mut rng),
                    seg(&mut rng),
                    0,
                    0,
                    0,
                    seg(&mut rng),
                ])
            })
            .collect(),
        ..pool(
            &mut rng,
            Some("attack-v6.example"),
            vec![nav],
            &slot_nets(14),
            1,
        )
    };
    add(
        "farm_ipv6",
        "600 addresses of one IPv6 /32 (a hosting provider)",
        Expect::Ban,
        vec![(v6, constant(12.0))],
        &mut rng,
    );

    let o = pool(
        &mut rng,
        Some("attack-o.example"),
        vec![nav],
        &slot_nets(15),
        1800,
    );
    add(
        "intermittent",
        "the farm, 20 minutes on, 20 minutes off",
        Expect::Ban,
        vec![(
            o,
            Box::new(|x| {
                if (x * 150.0 / 20.0) % 2.0 < 1.0 {
                    12.0
                } else {
                    0.0
                }
            }),
        )],
        &mut rng,
    );

    let split = Actor {
        sites: (0..20)
            .map(|n| Arc::from(format!("split-{n}.example")))
            .collect(),
        ..pool(&mut rng, None, vec![nav], &slot_nets(16), 1800)
    };
    add(
        "split_over_20_sites",
        "the farm spread over 20 fake referrers, each just over the per-IP budget",
        Expect::Hard,
        vec![(split, constant(12.0))],
        &mut rng,
    );

    let one_shot = Actor {
        ips: residential_ips(&mut rng, 100_000, 0.3),
        ..pool(
            &mut rng,
            Some("attack-r.example"),
            vec![nav],
            &slot_nets(17),
            1,
        )
    };
    add(
        "one_shot_residential",
        "100k residential proxy addresses, about one request each",
        Expect::Hard,
        vec![(one_shot, constant(12.0))],
        &mut rng,
    );

    let campus = Actor {
        ips: pool_ips(&mut rng, &[[141, 2]], 8),
        uas: browser_uas(120, "Windows NT 10.0; Win64; x64"),
        ua_per_ip: false,
        skewed: false,
        site: Some("campus.example".into()),
        sites: Vec::new(),
        headers: vec![star],
        calls: perf(),
        attacker: false,
    };
    add(
        "campus_nat",
        "300 students behind 8 NAT addresses of one /16, ~3x the CH budget",
        Expect::NoBan,
        vec![(campus, constant(3.0))],
        &mut rng,
    );

    let partner = Actor {
        ips: pool_ips(&mut rng, &[[5, 9]], 12),
        uas: vec!["partner-bot/1.0".into()],
        ua_per_ip: true,
        skewed: false,
        site: None,
        sites: Vec::new(),
        headers: vec![headers("application/json", "gzip")],
        calls: perf(),
        attacker: false,
    };
    add(
        "partner_servers",
        "12 servers of one partner without an API key, ~5x the CH budget together",
        Expect::NoBan,
        vec![(partner, constant(5.0))],
        &mut rng,
    );

    let viral = Actor {
        ips: residential_ips(&mut rng, 15_000, 0.35),
        uas: browser_uas(300, "Windows NT 10.0; Win64; x64"),
        ua_per_ip: true,
        skewed: true,
        site: Some("deadlock-api.com".into()),
        sites: Vec::new(),
        headers: vec![star],
        calls: perf(),
        attacker: false,
    };
    add(
        "own_site_viral",
        "15k real users on deadlock-api.com at ~8x the CH budget",
        Expect::NoBan,
        vec![(viral, constant(8.0))],
        &mut rng,
    );

    let tool_calls: Vec<Call> = [
        call("GET /v1/matches/{match_id}/salts", 0, 49.0),
        call("GET /v1/sql", 0, 1.0),
    ]
    .into_iter()
    .flatten()
    .collect();
    let tiny = Actor {
        ips: residential_ips(&mut rng, 6000, 0.35),
        uas: vec![
            "".into(),
            "ureq/3.5.1".into(),
            "statlocker-companion/1.2.7".into(),
        ],
        ua_per_ip: true,
        skewed: true,
        site: None,
        sites: Vec::new(),
        headers: vec![star],
        calls: tool_calls,
        attacker: false,
    };
    add(
        "tiny_bucket_crowd",
        "6k real users of tools sharing headers, rare calls to a 2/min quota (the 2026-12-15 false positive)",
        Expect::NoBan,
        vec![(tiny, constant(20.0))],
        &mut rng,
    );

    events.sort_by_key(|e| e.at_ms);
    (scenarios, events)
}
