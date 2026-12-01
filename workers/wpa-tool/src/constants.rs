//! Constants of the published grades, estimated from the live counters (`wpa_counts` through
//! `wpa_c`):
//!
//! - σ, the per-purchase SD of C (the SE of an item is σ / √n), and δ², the variance a day adds to
//!   an item's true C (drift). For an item's C on two days d1 < d2 with n1, n2 purchases,
//!   E[(C1 - C2)²] = σ² (1/n1 + 1/n2) + δ² (d2 - d1): a no-intercept regression over item × day
//!   pairs (weighted by the inverse squared expectation). Match clustering is in the day-to-day
//!   noise, so it is in σ.
//! - `k_hero` = σ² / τ², τ² being the spread of hero × item C around the item's C beyond noise.
//! - The half-life that minimises the error of an exponentially decayed mean for a C that drifts
//!   by δ² a day under daily noise σ² / N (the steady-state Kalman gain g of a local-level model;
//!   half-life = ln ½ / ln(1 - g)), the median over items of their daily purchases N.

use clickhouse::Row;
use serde::Deserialize;
use tracing::{info, warn};

use crate::day::Day;
use crate::{Error, exec};

const DAILY: &str = "wpa_cal_daily";
/// Days whose matches still arrive (high ranks first) are left out: the default window ends this
/// many days ago.
const END_LAG_DAYS: u32 = 14;
/// Spread no larger than noise: hero x item C equals the item's (the research's `K_NO_SPREAD`).
const K_NO_SPREAD: f64 = 1e12;
/// Item x day pairs needed for the regression.
const MIN_PAIRS: u64 = 100;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Last day (default: 14 days ago).
    #[arg(long, value_parser = Day::parse)]
    end: Option<Day>,
    /// Days in the window.
    #[arg(long, default_value_t = 28)]
    days: u32,
    /// Day pairs up to this many days apart enter the regression.
    #[arg(long, default_value_t = 3)]
    max_lag: u32,
    /// Items need this many purchases on a day to enter a pair (and as daily median for the
    /// half-life).
    #[arg(long, default_value_t = 1000.0)]
    min_daily: f64,
    /// Write `sigma`, `k_hero`, `half_life_days` and `drift_pp_per_day` to `wpa_params`.
    #[arg(long)]
    apply: bool,
}

impl Args {
    /// The daily recalibration of `wpa-tool run`.
    pub(crate) const fn daily() -> Self {
        Self {
            end: None,
            days: 28,
            max_lag: 3,
            min_daily: 1000.0,
            apply: true,
        }
    }
}

#[derive(Debug, Row, Deserialize)]
struct Fit {
    s2: f64,
    d2: f64,
    pairs: u64,
}

#[derive(Debug, Row, Deserialize)]
struct Estimate {
    value: f64,
    n: u64,
}

pub(crate) async fn calibrate(ch: &clickhouse::Client, args: &Args) -> Result<(), Error> {
    let result = run(ch, args).await;
    if let Err(e) = exec(ch, &format!("DROP TABLE IF EXISTS {DAILY} SYNC")).await {
        warn!("Could not drop {DAILY}: {e}");
    }
    result
}

/// `wpa_c` over `from`..`to` without decay or filters, per item (`bucket` 0) or hero x item (1).
fn wpa_c(bucket: u8, from: &Day, to: &Day) -> String {
    format!(
        "wpa_c(bucket = {bucket}, d_from = '{from}', d_to = '{to}', half_life = 0, rank_lo = -1, rank_hi = 127,
               heroes = [], min_from = 0, min_to = 65535)"
    )
}

async fn run(ch: &clickhouse::Client, args: &Args) -> Result<(), Error> {
    if args.days < 2 || args.max_lag == 0 {
        return Err(Error::Invalid(
            "need --days >= 2 and --max-lag >= 1".to_owned(),
        ));
    }
    let end = match &args.end {
        Some(d) => d.clone(),
        None => Day::server_today_minus(ch, END_LAG_DAYS).await?,
    };
    let days = Day::range(ch, &end, args.days).await?;
    let (Some(first), Some(last)) = (days.first(), days.last()) else {
        return Err(Error::Invalid("empty window".to_owned()));
    };
    daily_item_c(ch, &days).await?;
    let (s2, d2, pairs) = fit(ch, args).await?;
    let sigma = s2.sqrt();
    if !(sigma > 0.0 && sigma < 1.0) {
        return Err(Error::NotEnoughData(format!(
            "sigma {sigma} is outside (0, 1)"
        )));
    }
    let drift_pp = d2.sqrt() * 100.0;
    info!(
        "sigma {sigma:.4}, drift {drift_pp:.4} pp per day ({pairs} item x day pairs, {first}..{last})"
    );
    let k_hero = k_hero(ch, s2, first, last).await?;
    let half_life = half_life(ch, s2, d2, args.min_daily).await?;
    if !args.apply {
        info!("Dry run: pass --apply to write them to wpa_params");
        return Ok(());
    }
    let mut values = vec![
        ("sigma", sigma),
        ("k_hero", k_hero),
        ("drift_pp_per_day", drift_pp),
    ];
    if let Some(h) = half_life {
        values.push(("half_life_days", h));
    }
    let note = format!("calibrate-constants {first}..{last}");
    let rows = values
        .iter()
        .filter(|(_, v)| v.is_finite())
        .map(|(name, v)| format!("('{name}', {v}, '{note}')"))
        .collect::<Vec<_>>()
        .join(", ");
    exec(
        ch,
        &format!("INSERT INTO wpa_params (name, value, note) VALUES {rows}"),
    )
    .await?;
    exec(ch, "SYSTEM RELOAD DICTIONARY wpa_params_dict").await?;
    info!("Applied to wpa_params: {rows}");
    Ok(())
}

/// Each day's item C and purchases (no decay, no filters) into `wpa_cal_daily`.
async fn daily_item_c(ch: &clickhouse::Client, days: &[Day]) -> Result<(), Error> {
    exec(ch, &format!("DROP TABLE IF EXISTS {DAILY} SYNC")).await?;
    exec(
        ch,
        &format!(
            "CREATE TABLE {DAILY} (day Date, item_id UInt32, C Float64, n Float64) ENGINE = Memory"
        ),
    )
    .await?;
    for day in days {
        exec(
            ch,
            &format!(
                "INSERT INTO {DAILY} SELECT toDate('{day}'), item_id, toFloat64(assumeNotNull(C)), toFloat64(assumeNotNull(n_eff))
                 FROM {} WHERE C IS NOT NULL AND isFinite(C) AND n_eff > 0",
                wpa_c(0, day, day)
            ),
        )
        .await?;
    }
    Ok(())
}

/// σ² and δ² (as fractions, not pp) and the number of item x day pairs: least squares, then once
/// more weighted by the inverse squared expectation.
async fn fit(ch: &clickhouse::Client, args: &Args) -> Result<(f64, f64, u64), Error> {
    let fit_sql = |weight: &str| {
        format!(
            "SELECT (a22 * b1 - a12 * b2) / (a11 * a22 - a12 * a12) AS s2,
                    (a11 * b2 - a12 * b1) / (a11 * a22 - a12 * a12) AS d2, pairs
             FROM
             (
                 SELECT sum(wt * x1 * x1) AS a11, sum(wt * x1 * x2) AS a12, sum(wt * x2 * x2) AS a22,
                        sum(wt * x1 * y) AS b1, sum(wt * x2 * y) AS b2, count() AS pairs
                 FROM
                 (
                     SELECT pow((a.C - b.C) / 100, 2) AS y, 1 / a.n + 1 / b.n AS x1,
                            toFloat64(dateDiff('day', a.day, b.day)) AS x2, {weight} AS wt
                     FROM {DAILY} AS a INNER JOIN {DAILY} AS b ON a.item_id = b.item_id
                     WHERE b.day > a.day AND b.day <= a.day + {lag} AND a.n >= {min} AND b.n >= {min}
                 )
             )",
            lag = args.max_lag,
            min = args.min_daily
        )
    };
    let ols: Fit = ch.query_raw(&fit_sql("1")).fetch_one().await?;
    if ols.pairs < MIN_PAIRS || !ols.s2.is_finite() || ols.s2 <= 0.0 {
        return Err(Error::NotEnoughData(format!(
            "{} item x day pairs (sigma^2 {})",
            ols.pairs, ols.s2
        )));
    }
    let d2_ols = ols.d2.max(0.0);
    let wls: Fit = ch
        .query_raw(&fit_sql(&format!(
            "1 / pow(x1 * {} + x2 * {d2_ols}, 2)",
            ols.s2
        )))
        .fetch_one()
        .await?;
    if wls.s2.is_finite() && wls.s2 > 0.0 && wls.d2.is_finite() {
        Ok((wls.s2, wls.d2.max(0.0), wls.pairs))
    } else {
        Ok((ols.s2, d2_ols, ols.pairs))
    }
}

/// σ² / τ² over the hero x item cells with at least 30 effective purchases.
async fn k_hero(ch: &clickhouse::Client, s2: f64, first: &Day, last: &Day) -> Result<f64, Error> {
    // wpa_c's columns are Nullable (it joins with join_use_nulls): read plain Float64 / UInt64 only
    let est: Estimate = ch
        .query_raw(&format!(
            "SELECT toFloat64(if(tau2 > 0, {s2} / tau2, {K_NO_SPREAD})) AS value, toUInt64(n) AS n
             FROM
             (
                 SELECT avg(pow((c - ci) / 100, 2)) - avg({s2} / ne) AS tau2, count() AS n
                 FROM
                 (
                     SELECT assumeNotNull(C_raw) AS c, assumeNotNull(C_item) AS ci, assumeNotNull(n_eff) AS ne
                     FROM {} WHERE C_raw IS NOT NULL AND C_item IS NOT NULL AND n_eff >= 30
                 )
                 WHERE isFinite(c) AND isFinite(ci)
             )",
            wpa_c(1, first, last)
        ))
        .fetch_one()
        .await?;
    if est.n == 0 || !est.value.is_finite() || est.value <= 0.0 {
        return Err(Error::NotEnoughData(format!(
            "k_hero {} from {} hero x item cells",
            est.value, est.n
        )));
    }
    info!("k_hero {:.0} ({} hero x item cells)", est.value, est.n);
    Ok(est.value)
}

/// The median over items of the optimal half-life; none without drift.
async fn half_life(
    ch: &clickhouse::Client,
    s2: f64,
    d2: f64,
    min_daily: f64,
) -> Result<Option<f64>, Error> {
    if d2 <= 0.0 {
        warn!("No drift detected: no half-life recommendation");
        return Ok(None);
    }
    let est: Estimate = ch
        .query_raw(&format!(
            "SELECT quantileExact(0.5)(hl) AS value, count() AS n
             FROM
             (
                 SELECT median(n) AS daily, {d2} / ({s2} / daily) AS q, (sqrt(q * q + 4 * q) - q) / 2 AS g,
                        log(0.5) / log(1 - g) AS hl
                 FROM {DAILY} GROUP BY item_id HAVING daily >= {min_daily}
             )"
        ))
        .fetch_one()
        .await?;
    info!(
        "half-life {:.1} days (median of {} items)",
        est.value, est.n
    );
    Ok(Some(est.value).filter(|v| v.is_finite() && *v > 0.0))
}
