//! Win-probability buckets: the number of net-worth and item-value buckets per minute, their
//! edges (per-minute quantiles of the absolute leads) and the WP smoothing k, chosen by held-out
//! log loss. The win-probability table is built from the earlier days of a recent window and
//! scored on its last days, like the live table, which is built from earlier days and scores new
//! matches.

use clickhouse::Row;
use serde::Deserialize;
use tracing::{info, warn};

use crate::day::Day;
use crate::{Error, exec, sql};

const GRID: &str = "wpa_cal_grid";
const CAND_EDGES: &str = "wpa_cal_edges";
const CELLS: &str = "wpa_cal_cells";
const EDGES_STAGING: &str = "wpa_edges_staging";
const WP_STAGING: &str = "wpa_wp_daily_staging";

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Last day of the window (default: yesterday).
    #[arg(long, value_parser = Day::parse)]
    end: Option<Day>,
    /// Days in the window: the training days build the table, like the live table's 30 days.
    #[arg(long, default_value_t = 37)]
    days: u32,
    /// The window's last days are the test set.
    #[arg(long, default_value_t = 7)]
    test_days: u32,
    /// One training match in this many (`match_id % n = 0`). Keep 1: the table must be as dense as
    /// the live one, or coarser buckets win.
    #[arg(long, default_value_t = 1)]
    train_sample: u32,
    /// One test match in this many.
    #[arg(long, default_value_t = 8)]
    test_sample: u32,
    /// Candidate numbers of net-worth buckets per sign.
    #[arg(long, value_delimiter = ',', default_value = "9,12,15,20")]
    nw_buckets: Vec<u8>,
    /// Candidate numbers of item-value buckets per sign.
    #[arg(long, value_delimiter = ',', default_value = "5,7,9,12")]
    hd_buckets: Vec<u8>,
    /// Candidate WP smoothing k (pseudo-matches toward the coarser cell).
    #[arg(long, value_delimiter = ',', default_value = "5,10,20,40")]
    wp_k: Vec<f64>,
    /// Fewer buckets win when their log loss is within this of the best.
    #[arg(long, default_value_t = 0.0001)]
    tolerance: f64,
    /// Write the chosen edges and k and rebuild `wpa_wp_daily` with them.
    #[arg(long)]
    apply: bool,
    /// Days of `wpa_wp_daily` rebuilt with the new edges (its TTL).
    #[arg(long, default_value_t = 37)]
    rebuild_days: u32,
    /// Each rebuilt day is read in this many parts by match id (bounds memory).
    #[arg(long, default_value_t = 8)]
    rebuild_parts: u32,
}

#[derive(Debug, Row, Deserialize)]
struct LossRow {
    losses: Vec<f64>,
    samples: u64,
}

#[derive(Debug, Clone)]
struct Candidate {
    nw: u8,
    hd: u8,
    k: f64,
    loss: f64,
}

impl Candidate {
    fn buckets(&self) -> u16 {
        u16::from(self.nw).saturating_mul(u16::from(self.hd))
    }
}

pub(crate) async fn calibrate(ch: &clickhouse::Client, args: &Args) -> Result<(), Error> {
    let result = run(ch, args).await;
    for table in [GRID, CAND_EDGES, CELLS] {
        if let Err(e) = exec(ch, &format!("DROP TABLE IF EXISTS {table} SYNC")).await {
            warn!("Could not drop {table}: {e}");
        }
    }
    result
}

async fn run(ch: &clickhouse::Client, args: &Args) -> Result<(), Error> {
    args.check()?;
    let end = match &args.end {
        Some(d) => d.clone(),
        None => Day::server_today_minus(ch, 1).await?,
    };
    let days = Day::range(ch, &end, args.days).await?;
    let split = days
        .len()
        .checked_sub(usize::try_from(args.test_days).unwrap_or(usize::MAX))
        .ok_or_else(|| Error::Invalid("--test-days exceeds the window".to_owned()))?;
    let (train, test) = days
        .split_at_checked(split)
        .ok_or_else(|| Error::Invalid("window split".to_owned()))?;
    let (Some(train_from), Some(train_to), Some(test_from), Some(test_to)) =
        (train.first(), train.last(), test.first(), test.last())
    else {
        return Err(Error::Invalid("empty training or test days".to_owned()));
    };
    info!(
        "Window {train_from}..{test_to}: table from {train_from}..{train_to} (1 match in {}), test {test_from}..{test_to} (1 in {})",
        args.train_sample, args.test_sample
    );
    fill_grid(ch, train, args.train_sample, test, args.test_sample).await?;

    let train_grid =
        format!("(SELECT * FROM {GRID} WHERE day BETWEEN '{train_from}' AND '{train_to}')");
    let test_grid =
        format!("(SELECT * FROM {GRID} WHERE day BETWEEN '{test_from}' AND '{test_to}')");
    let mut candidates = Vec::new();
    for &nw in &args.nw_buckets {
        for &hd in &args.hd_buckets {
            write_edges(ch, CAND_EDGES, nw, hd, train_from, train_to).await?;
            let losses = evaluate(ch, &train_grid, &test_grid, CAND_EDGES, &args.wp_k).await?;
            for (&k, loss) in args.wp_k.iter().zip(losses) {
                info!("nw {nw:>2}, hd {hd:>2}, k {k:>4}: log loss {loss:.6}");
                candidates.push(Candidate { nw, hd, k, loss });
            }
        }
    }
    let current_edges: u64 = ch
        .query_raw("SELECT count() FROM wpa_edges")
        .fetch_one()
        .await?;
    if current_edges > 0 {
        let losses = evaluate(ch, &train_grid, &test_grid, "wpa_edges", &args.wp_k).await?;
        for (k, loss) in args.wp_k.iter().zip(losses) {
            info!("current edges, k {k:>4}: log loss {loss:.6}");
        }
    }

    let chosen = choose(&candidates, args.tolerance)?;
    for (name, value, options) in [
        ("--nw-buckets", chosen.nw, &args.nw_buckets),
        ("--hd-buckets", chosen.hd, &args.hd_buckets),
    ] {
        let edge = options.len() > 1
            && (options.iter().min() == Some(&value) || options.iter().max() == Some(&value));
        if edge {
            warn!("{value} is at the edge of {name}: widen the range to see past it");
        }
    }
    if args.wp_k.len() > 1
        && (args.wp_k.iter().copied().reduce(f64::min) == Some(chosen.k)
            || args.wp_k.iter().copied().reduce(f64::max) == Some(chosen.k))
    {
        warn!(
            "k {} is at the edge of --wp-k: widen the range to see past it",
            chosen.k
        );
    }
    if !args.apply {
        info!("Dry run: pass --apply to write the edges and k and rebuild wpa_wp_daily");
        return Ok(());
    }
    apply(ch, args, &chosen, train_from, test_to).await
}

impl Args {
    fn check(&self) -> Result<(), Error> {
        if self.train_sample == 0
            || self.test_sample == 0
            || self.test_days == 0
            || self.test_days >= self.days
        {
            return Err(Error::Invalid(
                "need samples >= 1 and 1 <= --test-days < --days".to_owned(),
            ));
        }
        if self
            .nw_buckets
            .iter()
            .chain(&self.hd_buckets)
            .any(|&n| n < 2)
            || self.wp_k.is_empty()
        {
            return Err(Error::Invalid(
                "bucket counts must be >= 2 and --wp-k non-empty".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The lowest log loss, or within `tolerance` of it the fewest buckets (finer cells are sparser
/// and cost more rows), with their best k.
fn choose(candidates: &[Candidate], tolerance: f64) -> Result<Candidate, Error> {
    let best = candidates
        .iter()
        .min_by(|a, b| a.loss.total_cmp(&b.loss))
        .ok_or_else(|| Error::Invalid("no candidates".to_owned()))?;
    let chosen = candidates
        .iter()
        .filter(|c| c.loss <= best.loss + tolerance)
        .min_by(|a, b| {
            a.buckets()
                .cmp(&b.buckets())
                .then(a.loss.total_cmp(&b.loss))
        })
        .unwrap_or(best)
        .clone();
    info!(
        "Best: nw {}, hd {}, k {} (log loss {:.6}). Chosen: nw {}, hd {}, k {} (log loss {:.6}, tolerance {tolerance})",
        best.nw, best.hd, best.k, best.loss, chosen.nw, chosen.hd, chosen.k, chosen.loss
    );
    Ok(chosen)
}

/// Queries per sampled day: a day's sample is read in this many parts (bounds memory).
const GRID_PARTS: u32 = 8;

/// The grid samples of one match in `train_sample` of the training days and one in `test_sample`
/// of the test days, into `wpa_cal_grid`.
async fn fill_grid(
    ch: &clickhouse::Client,
    train: &[Day],
    train_sample: u32,
    test: &[Day],
    test_sample: u32,
) -> Result<(), Error> {
    exec(ch, &format!("DROP TABLE IF EXISTS {GRID} SYNC")).await?;
    exec(
        ch,
        &format!(
            "CREATE TABLE {GRID} (day Date, match_id UInt64, view UInt8, tb Int16, nw Int64, hd Int64,
             obj Int8, dead Int8, won UInt8) ENGINE = MergeTree ORDER BY (day, tb)"
        ),
    )
    .await?;
    let days = train
        .iter()
        .map(|d| (d, train_sample))
        .chain(test.iter().map(|d| (d, test_sample)));
    for (day, sample) in days {
        // match_id % (sample * GRID_PARTS) = sample * j for j < GRID_PARTS: the matches with
        // match_id % sample = 0, in GRID_PARTS queries
        let parts = sample.saturating_mul(GRID_PARTS);
        for j in 0..GRID_PARTS {
            exec(
                ch,
                &format!(
                    "INSERT INTO {GRID} SELECT day, match_id, view, tb, nw, hd, obj, dead, won FROM ({})",
                    sql::grid(day, parts, sample.saturating_mul(j))
                ),
            )
            .await?;
        }
        info!("Sampled the grid of {day} (1 match in {sample})");
    }
    let samples: u64 = ch
        .query_raw(&format!("SELECT count() FROM {GRID}"))
        .fetch_one()
        .await?;
    info!("Grid sample: {samples} minute samples (both team views)");
    if samples == 0 {
        return Err(Error::NotEnoughData("no matches in the window".to_owned()));
    }
    Ok(())
}

/// Per-minute edges for `nw` net-worth and `hd` item-value buckets per sign: the quantiles of the
/// absolute leads of the grid sample's days `from`..`to`, into `table` (recreated like `wpa_edges`).
async fn write_edges(
    ch: &clickhouse::Client,
    table: &str,
    nw: u8,
    hd: u8,
    from: &Day,
    to: &Day,
) -> Result<(), Error> {
    let levels = |n: u8| {
        (1..n)
            .map(|i| format!("{:.12}", f64::from(i) / f64::from(n)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    exec(ch, &format!("DROP TABLE IF EXISTS {table} SYNC")).await?;
    exec(ch, &format!("CREATE TABLE {table} AS wpa_edges")).await?;
    exec(
        ch,
        &format!(
            "INSERT INTO {table} (tb, nw, hd)
             SELECT toUInt16(tb), arrayMap(x -> toFloat64(x), quantilesExact({})(abs(nw))),
                    arrayMap(x -> toFloat64(x), quantilesExact({})(abs(hd)))
             FROM {GRID} WHERE day BETWEEN '{from}' AND '{to}' AND tb >= 0 GROUP BY tb",
            levels(nw),
            levels(hd)
        ),
    )
    .await
}

/// Builds the training cells with the edges in `edges` and returns the test log loss per k.
async fn evaluate(
    ch: &clickhouse::Client,
    train_grid: &str,
    test_grid: &str,
    edges: &str,
    ks: &[f64],
) -> Result<Vec<f64>, Error> {
    exec(ch, &format!("DROP TABLE IF EXISTS {CELLS} SYNC")).await?;
    exec(
        ch,
        &format!(
            "CREATE TABLE {CELLS} ENGINE = Memory AS {}",
            sql::cells(&sql::bucketed(train_grid, edges))
        ),
    )
    .await?;
    let row: LossRow = ch
        .query_raw(&sql::log_loss(&sql::bucketed(test_grid, edges), CELLS, ks))
        .fetch_one()
        .await?;
    if row.samples == 0 || row.losses.len() != ks.len() {
        return Err(Error::NotEnoughData("no test samples".to_owned()));
    }
    Ok(row.losses)
}

/// Writes the chosen edges (from the whole window) and k, and rebuilds `wpa_wp_daily` with the
/// edges. The new table is built next to the live one and swapped in at the end, so scoring uses
/// the old edges and table until then.
async fn apply(
    ch: &clickhouse::Client,
    args: &Args,
    chosen: &Candidate,
    from: &Day,
    to: &Day,
) -> Result<(), Error> {
    if args.rebuild_parts == 0 {
        return Err(Error::Invalid("--rebuild-parts must be >= 1".to_owned()));
    }
    write_edges(ch, EDGES_STAGING, chosen.nw, chosen.hd, from, to).await?;
    let today = Day::server_today_minus(ch, 0).await?;
    let rebuild = Day::range(ch, &today, args.rebuild_days).await?;
    exec(ch, &format!("DROP TABLE IF EXISTS {WP_STAGING} SYNC")).await?;
    exec(ch, &format!("CREATE TABLE {WP_STAGING} AS wpa_wp_daily")).await?;
    for day in &rebuild {
        for part in 0..args.rebuild_parts {
            exec(
                ch,
                &format!(
                    "INSERT INTO {WP_STAGING} (day, level, tb, nw_b, hd_b, obj_b, dead_b, pts, wins, m) {}",
                    sql::wp_daily_rows(&sql::bucketed(
                        &format!("({})", sql::grid(day, args.rebuild_parts, part)),
                        EDGES_STAGING
                    ))
                ),
            )
            .await?;
        }
        info!("Rebuilt the win-probability counters of {day}");
    }
    let rows: u64 = ch
        .query_raw(&format!("SELECT count() FROM {WP_STAGING}"))
        .fetch_one()
        .await?;
    if rows == 0 {
        return Err(Error::NotEnoughData(
            "the rebuilt wpa_wp_daily is empty; keeping the current edges".to_owned(),
        ));
    }
    // Swap: edges first, then the table built with them. Rows the ingest writes in between (a
    // few seconds) count under mixed edges, which a 30-day table does not notice.
    exec(
        ch,
        &format!("EXCHANGE TABLES wpa_edges AND {EDGES_STAGING}"),
    )
    .await?;
    exec(ch, "SYSTEM RELOAD DICTIONARY wpa_edges_dict").await?;
    exec(ch, "TRUNCATE TABLE wpa_wp_daily").await?;
    exec(
        ch,
        &format!("INSERT INTO wpa_wp_daily SELECT * FROM {WP_STAGING}"),
    )
    .await?;
    exec(ch, "SYSTEM RELOAD DICTIONARY wpa_wp_dict").await?;
    let note = format!("calibrate-buckets {from}..{to}");
    exec(
        ch,
        &format!(
            "INSERT INTO wpa_params (name, value, note) VALUES ('wp_k', {k}, '{note}'), ('nw_buckets', {nw}, '{note}'),
             ('hd_buckets', {hd}, '{note}'), ('wp_test_log_loss', {loss}, '{note}')",
            k = chosen.k,
            nw = chosen.nw,
            hd = chosen.hd,
            loss = chosen.loss
        ),
    )
    .await?;
    exec(ch, "SYSTEM RELOAD DICTIONARY wpa_params_dict").await?;
    for table in [EDGES_STAGING, WP_STAGING] {
        exec(ch, &format!("DROP TABLE IF EXISTS {table} SYNC")).await?;
    }
    info!(
        "Applied: nw {} and hd {} buckets, k {}; wpa_wp_daily rebuilt ({rows} rows, {} days)",
        chosen.nw,
        chosen.hd,
        chosen.k,
        rebuild.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fewer_buckets_win_within_the_tolerance() {
        let c = |nw, hd, k, loss| Candidate { nw, hd, k, loss };
        let all = [
            c(20, 12, 20.0, 0.5000),
            c(15, 9, 20.0, 0.50005),
            c(15, 9, 10.0, 0.5003),
            c(9, 5, 20.0, 0.5010),
        ];
        let chosen = choose(&all, 0.0001).unwrap();
        assert_eq!((chosen.nw, chosen.hd, chosen.k), (15, 9, 20.0));
        let chosen = choose(&all, 0.0).unwrap();
        assert_eq!((chosen.nw, chosen.hd), (20, 12));
    }
}
