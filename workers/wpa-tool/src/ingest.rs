//! (Re-)ingestion of whole days through `wpa_states`, the same SELECT the insert-triggered
//! `mv_wpa_ingest` runs: the day's rows are deleted from the three tables and its matches are
//! inserted into `wpa_match_batch`, whose materialized views count them again.

use clickhouse::Row;
use serde::Deserialize;
use tracing::info;

use crate::day::Day;
use crate::{Error, exec};

#[derive(Debug, Row, Deserialize)]
struct Totals {
    counted: i64,
    purchases: i64,
    matches: u64,
}

/// Re-ingests `day` in `parts` parts by match id (or only part `only`, a sample for tests) and
/// checks that the counted purchases equal the purchases of the day's valid matches. Matches the
/// live ingest counted since the delete are skipped (as `mv_wpa_ingest` skips the ones this
/// counted), so it can run while matches of the day keep arriving.
pub(crate) async fn repair(
    ch: &clickhouse::Client,
    day: &Day,
    parts: u32,
    only: Option<u32>,
) -> Result<(), Error> {
    let parts_to_run: Vec<u32> = match only {
        _ if parts == 0 => return Err(Error::Invalid("--parts must be >= 1".to_owned())),
        Some(p) if p < parts => vec![p],
        Some(p) => {
            return Err(Error::Invalid(format!(
                "--part {p} is not below --parts {parts}"
            )));
        }
        None => (0..parts).collect(),
    };
    for table in ["wpa_counts", "wpa_wp_daily", "wpa_matches"] {
        exec(ch, &format!("DELETE FROM {table} WHERE day = '{day}'")).await?;
    }
    for part in parts_to_run {
        exec(
            ch,
            &format!(
                "INSERT INTO wpa_match_batch
                 SELECT * FROM wpa_states(d_from = '{day}', d_to = '{day}', parts = {parts}, part = {part})
                 WHERE match_id NOT IN (SELECT match_id FROM wpa_matches WHERE day = '{day}')"
            ),
        )
        .await?;
    }
    let t: Totals = ch
        .query_raw(&format!(
            "SELECT toInt64(ifNull((SELECT sum(n) FROM wpa_counts WHERE day = '{day}'), 0)) AS counted,
                    toInt64(ifNull((SELECT sum(purchases) FROM wpa_matches FINAL WHERE day = '{day}' AND valid = 1), 0)) AS purchases,
                    toUInt64(ifNull((SELECT count() FROM wpa_matches FINAL WHERE day = '{day}'), 0)) AS matches"
        ))
        .fetch_one()
        .await?;
    if t.counted != t.purchases {
        return Err(Error::Invalid(format!(
            "{day}: counted {} purchases, its matches have {}",
            t.counted, t.purchases
        )));
    }
    info!("{day}: {} matches, {} purchases", t.matches, t.purchases);
    Ok(())
}

/// Re-ingests every day from `to` back to `from`: newest first, since the age decay weighs recent
/// days most.
pub(crate) async fn backfill(
    ch: &clickhouse::Client,
    from: &Day,
    to: &Day,
    parts: u32,
    only: Option<u32>,
) -> Result<(), Error> {
    if from > to {
        return Err(Error::Invalid(format!("--from {from} is after --to {to}")));
    }
    let n: u32 = ch
        .query_raw(&format!(
            "SELECT toUInt32(dateDiff('day', toDate('{from}'), toDate('{to}')) + 1)"
        ))
        .fetch_one()
        .await?;
    for day in Day::range(ch, to, n).await?.iter().rev() {
        repair(ch, day, parts, only).await?;
    }
    Ok(())
}
