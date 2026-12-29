//! The weights of the draft terms on the win-probability logit (`draft_w_hero`, `draft_w_syn`,
//! `draft_w_cnt`): `logit wp = logit wp_table + w_hero · Δhero + w_syn · Δsynergy + w_cnt · counters`.
//!
//! A logistic regression with the state's WP as offset, on a sample of the purchases of the last
//! days of the window (`wpa_buys`, one row per team and moment), fitted by Newton's method in SQL.
//! A constant weight on the logit already fades in probability as the game is decided; per-minute
//! weights did no better (data-driven-wpa `docs/DRAFT.md`).

use clickhouse::Row;
use serde::Deserialize;
use tracing::{info, warn};

use crate::day::Day;
use crate::{Error, exec};

const SAMPLE: &str = "wpa_cal_draft";
/// The last this many days of the window are the sample.
const DAYS: u32 = 4;
/// Of 16 parts by match id, these many per day.
const PARTS: u32 = 16;
const SAMPLE_PARTS: u32 = 2;
const ITERATIONS: u32 = 10;
/// Weights outside this range are not applied (the draft terms are logits; ~1 is expected).
const SANE: (f64, f64) = (0.0, 3.0);
const MIN_ROWS: u64 = 100_000;

/// Gradient, Hessian and log loss of the sample at the current weights.
#[derive(Debug, Row, Deserialize)]
struct Step {
    n: u64,
    ll: f64,
    g1: f64,
    g2: f64,
    g3: f64,
    h11: f64,
    h12: f64,
    h13: f64,
    h22: f64,
    h23: f64,
    h33: f64,
}

/// The determinant of a 3 × 3 matrix given by rows.
fn det3(m: [[f64; 3]; 3]) -> f64 {
    let [[m00, m01, m02], [m10, m11, m12], [m20, m21, m22]] = m;
    m00.mul_add(
        m11.mul_add(m22, -(m12 * m21)),
        m01.mul_add(
            -m10.mul_add(m22, -(m12 * m20)),
            m02 * m10.mul_add(m21, -(m11 * m20)),
        ),
    )
}

/// Solves the symmetric 3 × 3 system `H x = g` (Cramer's rule); `None` when singular.
fn solve(s: &Step) -> Option<[f64; 3]> {
    let h = [
        [s.h11, s.h12, s.h13],
        [s.h12, s.h22, s.h23],
        [s.h13, s.h23, s.h33],
    ];
    let g = [s.g1, s.g2, s.g3];
    let det = det3(h);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let column = |k: usize| {
        let mut m = h;
        for (row, gv) in m.iter_mut().zip(g) {
            if let Some(cell) = row.get_mut(k) {
                *cell = gv;
            }
        }
        det3(m) / det
    };
    Some([column(0), column(1), column(2)])
}

pub(crate) async fn calibrate(ch: &clickhouse::Client, days: &[Day]) -> Result<[f64; 3], Error> {
    let result = run(ch, days).await;
    if let Err(e) = exec(ch, &format!("DROP TABLE IF EXISTS {SAMPLE} SYNC")).await {
        warn!("Could not drop {SAMPLE}: {e}");
    }
    result
}

async fn run(ch: &clickhouse::Client, days: &[Day]) -> Result<[f64; 3], Error> {
    let skip = days
        .len()
        .saturating_sub(usize::try_from(DAYS).unwrap_or(usize::MAX));
    let sample_days = days.get(skip..).unwrap_or_default();
    exec(ch, &format!("DROP TABLE IF EXISTS {SAMPLE} SYNC")).await?;
    exec(
        ch,
        &format!(
            "CREATE TABLE {SAMPLE} (l Float64, a Float64, b Float64, c Float64, y UInt8) ENGINE = MergeTree ORDER BY tuple()"
        ),
    )
    .await?;
    for day in sample_days {
        for part in 0..SAMPLE_PARTS {
            exec(
                ch,
                &format!(
                    "INSERT INTO {SAMPLE}
                     SELECT log(any(wpt) / (1 - any(wpt))), any(dr_hero), any(dr_syn), any(dr_cnt), any(won)
                     FROM (SELECT *, greatest(1e-6, least(1 - 1e-6, wp_table)) AS wpt
                           FROM wpa_buys(d_from = '{day}', d_to = '{day}', parts = {PARTS}, part = {part}))
                     GROUP BY match_id, team, t"
                ),
            )
            .await?;
        }
    }
    let step = |w: [f64; 3]| {
        let [w1, w2, w3] = w;
        format!(
            "SELECT count() AS n, -avg(y * log(p) + (1 - y) * log(1 - p)) AS ll,
                    sum(a * (y - p)) AS g1, sum(b * (y - p)) AS g2, sum(c * (y - p)) AS g3,
                    sum(a * a * q) AS h11, sum(a * b * q) AS h12, sum(a * c * q) AS h13,
                    sum(b * b * q) AS h22, sum(b * c * q) AS h23, sum(c * c * q) AS h33
             FROM (SELECT *, greatest(1e-9, least(1 - 1e-9, 1 / (1 + exp(-(l + {w1} * a + {w2} * b + {w3} * c))))) AS p,
                          p * (1 - p) AS q FROM {SAMPLE})"
        )
    };
    let base: Step = ch.query_raw(&step([0.0; 3])).fetch_one().await?;
    if base.n < MIN_ROWS {
        return Err(Error::NotEnoughData(format!(
            "draft weights: {} sample rows",
            base.n
        )));
    }
    let mut w = [0.0_f64; 3];
    let mut last = base.ll;
    for _ in 0..ITERATIONS {
        let s: Step = ch.query_raw(&step(w)).fetch_one().await?;
        last = s.ll;
        let delta = solve(&s)
            .ok_or_else(|| Error::NotEnoughData("draft weights: singular Hessian".to_owned()))?;
        w = [w[0] + delta[0], w[1] + delta[1], w[2] + delta[2]];
        if delta.iter().all(|d| d.abs() < 1e-6) {
            break;
        }
    }
    let fin: Step = ch.query_raw(&step(w)).fetch_one().await?;
    if fin.ll.is_finite() {
        last = fin.ll;
    }
    info!(
        "draft weights hero {:.3}, synergy {:.3}, counters {:.3}: log loss {:.5} -> {last:.5} ({} team moments)",
        w[0], w[1], w[2], base.ll, base.n
    );
    if w.iter()
        .any(|x| !x.is_finite() || *x < SANE.0 || *x > SANE.1)
    {
        return Err(Error::NotEnoughData(format!(
            "draft weights {w:?} outside {SANE:?}"
        )));
    }
    Ok(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solve_inverts_the_hessian() {
        // H = [[2, 1, 0], [1, 3, 1], [0, 1, 4]], x = [1, -1, 2] -> g = H x = [1, 0, 7]
        let s = Step {
            n: 1,
            ll: 0.0,
            g1: 1.0,
            g2: 0.0,
            g3: 7.0,
            h11: 2.0,
            h12: 1.0,
            h13: 0.0,
            h22: 3.0,
            h23: 1.0,
            h33: 4.0,
        };
        let x = solve(&s).unwrap();
        for (got, want) in x.iter().zip([1.0, -1.0, 2.0]) {
            assert!((got - want).abs() < 1e-9, "{x:?}");
        }
    }
}
