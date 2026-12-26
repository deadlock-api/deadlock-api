//! What the watcher remembers of each site beyond its decaying statistics: how many addresses
//! used the site in each hour, whether that hour surged, and which addresses used it in hours
//! that didn't. The API keeps it in Redis, so restarts and the other replica share it; the
//! simulator keeps it in memory.
//!
//! A farm can spread its requests over so many residential addresses that no network is dense
//! and no address rotates (2026-12-22: 86k addresses, three requests each within two seconds,
//! ~6.6 TB of `ClickHouse` reads in 22 hours). What still gives it away is the site's own past:
//! a few hundred addresses a day before, tens of thousands an hour during. Its [`baseline`]
//! leaves surge hours out, so a long-running farm doesn't become the normal, and only addresses
//! of quiet hours become known, so the farm's never do.
//!
//! [`baseline`]: History::baseline

use core::net::IpAddr;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub const HOUR_MS: u64 = 60 * 60_000;

/// One site's addresses in one hour: as many as either replica saw, surging if either saw it.
///
/// `surge` covers every hour that isn't quiet (see `Config::learn_factor`): such hours stay out
/// of the baseline and teach no addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SiteHour {
    pub ips: u32,
    pub surge: bool,
}

impl SiteHour {
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        Self {
            ips: self.ips.max(other.ips),
            surge: self.surge || other.surge,
        }
    }
}

/// The addresses that used a site in quiet hours, with the last such hour (hours since the
/// epoch).
pub type Known = HashMap<IpAddr, u64>;

#[derive(Debug, Default, Clone)]
struct Site {
    hours: BTreeMap<u64, SiteHour>,
    known: Arc<Known>,
}

/// See the module docs. Hours are counted since the Unix epoch.
#[derive(Debug, Default, Clone)]
pub struct History {
    /// The first hour the history covers: hours before it are unknown, later ones without a
    /// record had no requests.
    since_hour: Option<u64>,
    sites: HashMap<Arc<str>, Site>,
}

/// How a site's baseline is taken (see [`History::baseline`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BaselineRule {
    /// Hours looked back.
    pub hours: u64,
    /// Fewest hours of history before there is a baseline at all.
    pub warm_hours: u64,
    /// The quantile of the quiet hours' address counts (a typical busy hour).
    pub quantile: f64,
}

impl History {
    #[must_use]
    pub fn new(since_hour: Option<u64>) -> Self {
        Self {
            since_hour,
            sites: HashMap::new(),
        }
    }

    #[must_use]
    pub const fn since_hour(&self) -> Option<u64> {
        self.since_hour
    }

    /// Records `site`'s addresses in `hour`, merged with what is already known of that hour.
    pub fn record_hour(&mut self, site: &Arc<str>, hour: u64, value: SiteHour) {
        let entry = self
            .sites
            .entry(Arc::clone(site))
            .or_default()
            .hours
            .entry(hour)
            .or_default();
        *entry = entry.merge(value);
    }

    /// The record of `site` in `hour`, if any.
    #[must_use]
    pub fn hour(&self, site: &str, hour: u64) -> Option<SiteHour> {
        self.sites.get(site)?.hours.get(&hour).copied()
    }

    /// Remembers that `ips` used `site` in the quiet `hour`. At most `max` addresses are kept
    /// per site; past it new ones are left out.
    pub fn add_known(&mut self, site: &Arc<str>, hour: u64, ips: &[IpAddr], max: usize) {
        if ips.is_empty() {
            return;
        }
        let known = Arc::make_mut(&mut self.sites.entry(Arc::clone(site)).or_default().known);
        for ip in ips {
            if let Some(last) = known.get_mut(ip) {
                *last = (*last).max(hour);
            } else if known.len() < max {
                known.insert(*ip, hour);
            }
        }
    }

    /// The addresses with a history on `site`.
    #[must_use]
    pub fn known(&self, site: &str) -> Arc<Known> {
        self.sites
            .get(site)
            .map_or_else(Arc::default, |s| Arc::clone(&s.known))
    }

    /// A typical busy hour of `site`: the `rule.quantile` of its addresses per hour over the
    /// `rule.hours` before `now_hour`, hours without requests counting as zero and surge hours
    /// left out. `None` until the history covers `rule.warm_hours`, or if every hour surged.
    #[must_use]
    pub fn baseline(&self, site: &str, now_hour: u64, rule: BaselineRule) -> Option<f64> {
        let since = self.since_hour?;
        let from = now_hour.saturating_sub(rule.hours).max(since);
        if now_hour.saturating_sub(from) < rule.warm_hours {
            return None;
        }
        let hours = self.sites.get(site).map(|s| &s.hours);
        let mut counts: Vec<u32> = Vec::new();
        for hour in from..now_hour {
            match hours.and_then(|h| h.get(&hour)) {
                Some(h) if h.surge => {}
                Some(h) => counts.push(h.ips),
                None => counts.push(0),
            }
        }
        if counts.is_empty() {
            return None;
        }
        counts.sort_unstable();
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "an index within the counts"
        )]
        let index = ((counts.len() as f64 - 1.0) * rule.quantile.clamp(0.0, 1.0)).round() as usize;
        counts.get(index).map(|&c| f64::from(c))
    }

    /// Drops hours and known addresses older than `keep_hours` before `now_hour`.
    pub fn prune(&mut self, now_hour: u64, keep_hours: u64) {
        let oldest = now_hour.saturating_sub(keep_hours);
        self.sites.retain(|_, site| {
            site.hours = site.hours.split_off(&oldest);
            if site.known.values().any(|&h| h < oldest) {
                Arc::make_mut(&mut site.known).retain(|_, h| *h >= oldest);
            }
            !site.hours.is_empty() || !site.known.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: BaselineRule = BaselineRule {
        hours: 168,
        warm_hours: 24,
        quantile: 0.9,
    };

    #[test]
    fn baseline_needs_warm_history_and_skips_surges() {
        let site: Arc<str> = "a.example".into();
        let mut history = History::new(Some(1000));
        for hour in 1000..1030 {
            history.record_hour(
                &site,
                hour,
                SiteHour {
                    ips: 10,
                    surge: false,
                },
            );
        }
        assert_eq!(history.baseline("a.example", 1020, RULE), None);
        assert_eq!(history.baseline("a.example", 1030, RULE), Some(10.0));
        // Twenty surge hours later the baseline is still the quiet one.
        for hour in 1030..1050 {
            history.record_hour(
                &site,
                hour,
                SiteHour {
                    ips: 5000,
                    surge: true,
                },
            );
        }
        assert_eq!(history.baseline("a.example", 1050, RULE), Some(10.0));
        // A site never seen has a baseline of zero once the history is warm.
        assert_eq!(history.baseline("new.example", 1050, RULE), Some(0.0));
    }

    #[test]
    fn hours_merge_and_known_addresses_expire() {
        let site: Arc<str> = "a.example".into();
        let mut history = History::new(Some(0));
        history.record_hour(
            &site,
            5,
            SiteHour {
                ips: 3,
                surge: false,
            },
        );
        history.record_hour(
            &site,
            5,
            SiteHour {
                ips: 2,
                surge: true,
            },
        );
        assert_eq!(
            history.hour("a.example", 5),
            Some(SiteHour {
                ips: 3,
                surge: true
            })
        );
        let ip: IpAddr = [1, 2, 3, 4].into();
        history.add_known(&site, 5, &[ip], 10);
        assert!(history.known("a.example").contains_key(&ip));
        history.prune(200, 168);
        assert!(history.known("a.example").is_empty());
    }
}
