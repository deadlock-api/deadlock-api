//! `k_hero`, the shrinkage of hero × item C toward the item's C, calibrated on the same player
//! playing the same hero.
//!
//! The spread of hero × item C around the item's C is mostly who plays which item on a hero, not
//! what the item does on that hero: between players the hero-specific part predicts outcomes, within
//! a player it barely does (tested 2026-12-29, data-driven-wpa `docs/HERO_SHRINKAGE.md`). So `k` is
//! chosen on what a player gains by switching builds:
//!
//! 1. Train: hero × item and item C over the first days of the window (`wpa_c`, no decay).
//! 2. Test: a sample of the purchases of the last days (`wpa_buys`, scored as `mv_wpa_counts` does).
//!    Each purchase gets its item part `C_item` and, for each candidate `k`, its hero part
//!    `n_eff / (n_eff + k) · (C_hero − C_item)`, both minus their mean in the purchase's cell (tier,
//!    hero, 10 minutes, WP decile): what it adds over the other purchases in that spot.
//! 3. Per player and match, the sums of both parts against the outcome above the win probability of
//!    the player's first purchase; within each player × hero (two or more matches), demeaned.
//! 4. Regress the outcome on both parts. With the right shrinkage the hero part's coefficient is 1:
//!    weaker shrinkage overstates the hero-specific differences (coefficient below 1). `k` is where
//!    the coefficient crosses 1, interpolated in log `k` over the candidates.

use clickhouse::Row;
use serde::Deserialize;
use tracing::{info, warn};

use crate::day::Day;
use crate::{Error, exec};

const BUYS: &str = "wpa_cal_buys";
const HERO: &str = "wpa_cal_hero";
const ITEM: &str = "wpa_cal_item";
/// Candidate `k` (effective purchases), increasing.
const KS: [f64; 8] = [1e3, 3e3, 1e4, 3e4, 1e5, 3e5, 1e6, 3e6];
/// The last this many days of the window are the test days; the rest train.
const TEST_DAYS: u32 = 4;
/// Test purchases: these parts of each test day, of 16 by match id (a quarter).
const PARTS: u32 = 16;
const SAMPLE_PARTS: u32 = 4;
/// Jackknife groups (by match id) for the standard error.
const GROUPS: u64 = 20;
/// Player-matches (of players with two or more on the same hero) needed for an estimate.
const MIN_PLAYER_MATCHES: u64 = 100_000;

/// Sums of products of the demeaned player-match variables in one jackknife group: `a` the item
/// part, `y` the outcome, `b` the hero part per candidate `k`.
#[derive(Debug, Row, Deserialize)]
struct Sums {
    n: u64,
    aa: f64,
    ay: f64,
    ab: Vec<f64>,
    bb: Vec<f64>,
    by: Vec<f64>,
}

/// The hero part's coefficient per candidate `k` from summed products (`None`: singular).
fn coefficients(s: &[&Sums]) -> Vec<Option<f64>> {
    let total = |f: &dyn Fn(&Sums) -> f64| s.iter().map(|x| f(x)).sum::<f64>();
    let aa = total(&|x| x.aa);
    let ay = total(&|x| x.ay);
    (0..KS.len())
        .map(|i| {
            let at = |v: &Vec<f64>| v.get(i).copied().unwrap_or(f64::NAN);
            let ab = total(&|x| at(&x.ab));
            let bb = total(&|x| at(&x.bb));
            let by = total(&|x| at(&x.by));
            let det = aa.mul_add(bb, -(ab * ab));
            (det.is_finite() && det > 0.0).then(|| aa.mul_add(by, -(ab * ay)) / det)
        })
        .collect()
}

/// `k` where the coefficient crosses 1, interpolated in log `k`: the first candidate when it is
/// already at or above 1, the last when it never gets there.
fn crossing(coef: &[Option<f64>]) -> Option<f64> {
    let points: Vec<(f64, f64)> = KS
        .iter()
        .zip(coef)
        .filter_map(|(k, c)| c.map(|c| (*k, c)))
        .collect();
    let (first, last) = (points.first()?, points.last()?);
    if first.1 >= 1.0 {
        return Some(first.0);
    }
    for pair in points.windows(2) {
        if let [(k0, c0), (k1, c1)] = pair
            && *c0 < 1.0
            && *c1 >= 1.0
        {
            let (x0, x1) = (k0.ln(), k1.ln());
            return Some((x0 + (x1 - x0) * (1.0 - c0) / (c1 - c0)).exp());
        }
    }
    Some(last.0)
}

pub(crate) async fn calibrate(ch: &clickhouse::Client, days: &[Day]) -> Result<f64, Error> {
    let result = run(ch, days).await;
    for table in [BUYS, HERO, ITEM] {
        if let Err(e) = exec(ch, &format!("DROP TABLE IF EXISTS {table} SYNC")).await {
            warn!("Could not drop {table}: {e}");
        }
    }
    result
}

async fn run(ch: &clickhouse::Client, days: &[Day]) -> Result<f64, Error> {
    let split = days
        .len()
        .checked_sub(usize::try_from(TEST_DAYS).unwrap_or(usize::MAX))
        .filter(|n| *n >= 7)
        .ok_or_else(|| {
            Error::NotEnoughData(format!(
                "k_hero needs {TEST_DAYS} test days and a week to train on"
            ))
        })?;
    let (train, test) = days
        .split_at_checked(split)
        .ok_or_else(|| Error::Invalid("k_hero window split".to_owned()))?;
    let (Some(t0), Some(t1), Some(first_test)) = (train.first(), train.last(), test.first()) else {
        return Err(Error::Invalid("empty k_hero window".to_owned()));
    };
    load(ch, t0, t1, test).await?;
    let sums = sums(ch).await?;
    let n: u64 = sums.iter().map(|s| s.n).sum();
    if n < MIN_PLAYER_MATCHES {
        return Err(Error::NotEnoughData(format!("k_hero: {n} player-matches")));
    }
    let (k, se_log, coef) = estimate(&sums)?;
    let table = KS
        .iter()
        .zip(&coef)
        .map(|(k, c)| {
            format!(
                "{k:.0}: {}",
                c.map_or_else(|| "-".to_owned(), |c| format!("{c:.2}"))
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    info!(
        "k_hero {k:.0} (x/÷ {:.2}; hero-part coefficient by k: {table}; {n} player-matches, trained {t0}..{t1}, tested from {first_test})",
        se_log.exp()
    );
    Ok(k)
}

/// Train item and hero x item C over `t0`..`t1` into the item and hero tables, the test days'
/// sampled purchases into the purchases table.
async fn load(ch: &clickhouse::Client, t0: &Day, t1: &Day, test: &[Day]) -> Result<(), Error> {
    let wpa_c = |bucket: u8| {
        format!(
            "wpa_c(bucket = {bucket}, d_from = '{t0}', d_to = '{t1}', half_life = 0, rank_lo = -1, rank_hi = 127,
                   heroes = [], min_from = 0, min_to = 65535)"
        )
    };
    for table in [BUYS, HERO, ITEM] {
        exec(ch, &format!("DROP TABLE IF EXISTS {table} SYNC")).await?;
    }
    // wpa_c's columns are Nullable (it joins with join_use_nulls): read plain Float64 only
    exec(
        ch,
        &format!(
            "CREATE TABLE {ITEM} ENGINE = Memory AS
             SELECT toUInt32(item_id) AS item_id, toFloat64(assumeNotNull(C_raw)) AS ci
             FROM {} WHERE C_raw IS NOT NULL AND isFinite(C_raw)",
            wpa_c(0)
        ),
    )
    .await?;
    exec(
        ch,
        &format!(
            "CREATE TABLE {HERO} ENGINE = Memory AS
             SELECT toUInt8(bucket) AS hero_id, toUInt32(item_id) AS item_id, toFloat64(assumeNotNull(C_raw)) AS ch,
                    toFloat64(assumeNotNull(n_eff)) AS ne
             FROM {} WHERE C_raw IS NOT NULL AND isFinite(C_raw) AND n_eff > 0",
            wpa_c(1)
        ),
    )
    .await?;
    exec(
        ch,
        &format!(
            "CREATE TABLE {BUYS} (match_id UInt64, account UInt32, hero_id UInt8, tier UInt8, tb UInt8, wpbin Int8,
                                  item_id UInt32, t UInt32, won UInt8, wp Float64)
             ENGINE = MergeTree ORDER BY (account, hero_id, match_id)"
        ),
    )
    .await?;
    for day in test {
        for part in 0..SAMPLE_PARTS {
            exec(
                ch,
                &format!(
                    "INSERT INTO {BUYS}
                     SELECT match_id, account, hero_id, tier, toUInt8(least(255, intDiv(t, 600))), wpbin, item_id, t, won, wp
                     FROM wpa_buys(d_from = '{day}', d_to = '{day}', parts = {PARTS}, part = {part})"
                ),
            )
            .await?;
        }
    }
    Ok(())
}

/// The summed products per jackknife group.
async fn sums(ch: &clickhouse::Client) -> Result<Vec<Sums>, Error> {
    let ks = KS
        .iter()
        .map(|k| format!("{k:.1}"))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(ch
        .query_raw(&format!(
            "WITH [{ks}] AS ks,
             p AS
             (
                 SELECT b.match_id AS match_id, b.account AS account, b.hero_id AS hero_id, b.t AS t, b.won AS won, b.wp AS wp,
                        b.tier AS tier, b.tb AS tb, b.wpbin AS wpbin,
                        ifNull(i.ci, 0.) AS ci, if(h.ne > 0, h.ch, ci) AS chv, ifNull(h.ne, 0.) AS ne
                 FROM {BUYS} AS b
                 LEFT JOIN {ITEM} AS i ON i.item_id = b.item_id
                 LEFT JOIN {HERO} AS h ON h.hero_id = b.hero_id AND h.item_id = b.item_id
             ),
             -- each purchase's parts over the other purchases of its cell
             d AS
             (
                 SELECT match_id, account, hero_id, t, won, wp,
                        ci - avg(ci) OVER cell AS a,
                        arrayMap(k -> ne / (ne + k) * (chv - ci), ks) AS b0,
                        arrayMap((x, m) -> x - m, b0, avgForEach(b0) OVER cell) AS b
                 FROM p
                 WINDOW cell AS (PARTITION BY tier, hero_id, tb, wpbin)
             ),
             pm AS
             (
                 SELECT account, hero_id, match_id, sum(a) AS sa, sumForEach(b) AS sb, 100 * (any(won) - argMin(wp, t)) AS y
                 FROM d GROUP BY account, hero_id, match_id
             ),
             -- within each player x hero with two or more matches
             w AS
             (
                 SELECT match_id, sa - avg(sa) OVER ph AS a, arrayMap((x, m) -> x - m, sb, avgForEach(sb) OVER ph) AS b,
                        y - avg(y) OVER ph AS y, count() OVER ph AS games
                 FROM pm
                 WINDOW ph AS (PARTITION BY account, hero_id)
             )
             SELECT count() AS n, sum(a * a) AS aa, sum(a * y) AS ay, sumForEach(arrayMap(x -> a * x, b)) AS ab,
                    sumForEach(arrayMap(x -> x * x, b)) AS bb, sumForEach(arrayMap(x -> x * y, b)) AS by
             FROM w WHERE games >= 2
             GROUP BY match_id % {GROUPS}"
        ))
        .fetch_all()
        .await?)
}

/// `k`, the jackknife standard error of `ln k` and the coefficient per candidate.
fn estimate(sums: &[Sums]) -> Result<(f64, f64, Vec<Option<f64>>), Error> {
    let all: Vec<&Sums> = sums.iter().collect();
    let coef = coefficients(&all);
    let k =
        crossing(&coef).ok_or_else(|| Error::NotEnoughData("k_hero: no coefficient".to_owned()))?;
    let logs: Vec<f64> = (0..sums.len())
        .filter_map(|leave| {
            let rest: Vec<&Sums> = sums
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != leave)
                .map(|(_, s)| s)
                .collect();
            crossing(&coefficients(&rest)).map(f64::ln)
        })
        .collect();
    let g: f64 = logs.iter().map(|_| 1.0).sum();
    let mean = logs.iter().sum::<f64>() / g;
    let se_log = ((g - 1.0) / g * logs.iter().map(|x| (x - mean).powi(2)).sum::<f64>()).sqrt();
    Ok((k, se_log, coef))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossing_interpolates_in_log_k() {
        let coef = [0.1, 0.2, 0.3, 0.4, 0.6, 1.1, 2.0, 3.0].map(Some);
        let k = crossing(&coef).unwrap();
        let expected = (1e5_f64.ln() + (3e5_f64.ln() - 1e5_f64.ln()) * 0.4 / 0.5).exp();
        assert!((k - expected).abs() < 1.0, "{k} vs {expected}");
    }

    #[test]
    fn crossing_clamps_to_the_candidates() {
        assert_eq!(crossing(&[Some(1.2); 8]), Some(1e3));
        assert_eq!(crossing(&[Some(0.2); 8]), Some(3e6));
        assert_eq!(crossing(&[None; 8]), None);
    }

    #[test]
    fn coefficients_solve_the_two_part_regression() {
        // y = 1.2 a + 1.0 b exactly: the hero part's coefficient is 1 for every k
        let s = Sums {
            n: 3,
            aa: 2.0,
            ay: 1.2 * 2.0 + 0.5,
            ab: vec![0.5; KS.len()],
            bb: vec![1.0; KS.len()],
            by: vec![1.2 * 0.5 + 1.0; KS.len()],
        };
        for c in coefficients(&[&s]) {
            assert!((c.unwrap() - 1.0).abs() < 1e-9);
        }
    }
}
