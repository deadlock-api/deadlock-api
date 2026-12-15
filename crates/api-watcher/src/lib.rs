//! Finds swarms: many IP addresses without an API key that act as one caller, and together use
//! far more than one address may. Bans them as precisely as the traffic allows.
//!
//! Per-IP rate limits assume one client per address. A client that spreads its requests over a
//! pool of addresses (a proxy pool, a cloud range) stays under every per-IP limit while it costs
//! as much as hundreds of clients. On 2026-12-14 one did: ~1.8k rotating addresses in three
//! cloud /16s, sending the same referer and calls, saturated `ClickHouse` for seven hours.
//!
//! The [`Watcher`] groups requests by a [`SwarmKey`] (the site the calls come from, else a
//! fingerprint of the request headers), keeps decaying statistics per group (addresses,
//! networks, IPv6 share, user agents) and the cost the group was charged per rate limit bucket.
//! When a group, counted as one caller, used more than [`Config::over_limit`] times a per-IP
//! quota, and its traffic looks like one pool rather than a crowd of real users, it is banned:
//! requests with the same key from the networks that carried it, plus the addresses only it
//! used. Bans expire, and a group banned again soon after gets a longer one.
//!
//! The watcher is pure: [`Watcher::observe`] takes events with their timestamps and returns new
//! bans, so the API runs it on live requests and `watcher-sim` replays logs through it.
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

mod keys;
mod net;
mod watcher;
mod window;

pub use keys::{Keys, fnv1a, site_of};
pub use net::{Cidr, Net};
pub use watcher::{
    Ban, BanReason, BanScope, Charge, Config, Event, IpQuota, KeyMode, SwarmKey, SwarmStats,
    Watcher,
};
