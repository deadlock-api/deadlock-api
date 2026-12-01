//! (Re-)ingestion of whole days through `wpa_states`, the same SELECT the insert-triggered
//! `mv_wpa_ingest` runs, into `wpa_match_batch`, whose materialized views count the matches.
//!
//! - `backfill` counts the matches inserted into `match_player` before `mv_wpa_ingest` existed
//!   and not counted yet. It deletes nothing and leaves every later insert to the view, so it can run
//!   next to the live ingest and be re-run after an interruption.
//! - `repair` deletes a day and counts it again (after a `WPACountsMismatch` alert).
//! - `count-owned` counts the owned-item counters (`wpa_counts_owned`) of the matches `wpa_matches`
//!   has and `wpa_owned_matches` not yet, through `wpa_owned_batch`: off the insert path, every few
//!   minutes in `run`, and the history on its first run.

use clickhouse::Row;
use serde::Deserialize;
use tracing::{info, warn};

use crate::day::Day;
use crate::{Error, exec};

/// A repair whose totals disagree is run again this many times: a live insert of the day whose
/// views are still writing when a part is read can be counted by both.
const REPAIR_ATTEMPTS: u32 = 3;

/// Matches inserted before this were never seen by `mv_wpa_ingest` (its creation time; without
/// the view, every match).
const BEFORE_INGEST: &str = "(SELECT if(count() = 0, now() + INTERVAL 1 DAY, any(metadata_modification_time))
                             FROM system.tables WHERE database = currentDatabase() AND name = 'mv_wpa_ingest')";

#[derive(Debug, Row, Deserialize)]
struct Totals {
    counted: i64,
    purchases: i64,
    matches: u64,
}

fn parts_to_run(parts: u32, only: Option<u32>) -> Result<Vec<u32>, Error> {
    match only {
        _ if parts == 0 => Err(Error::Invalid("--parts must be >= 1".to_owned())),
        Some(p) if p < parts => Ok(vec![p]),
        Some(p) => Err(Error::Invalid(format!(
            "--part {p} is not below --parts {parts}"
        ))),
        None => Ok((0..parts).collect()),
    }
}

/// Inserts the day's matches that pass `filter` (a condition on `wpa_states` rows) into `batch`
/// (`wpa_match_batch` feeds every counter, `wpa_owned_batch` only the owned-item ones), part by part.
async fn insert_day(
    ch: &clickhouse::Client,
    batch: &str,
    day: &Day,
    parts: u32,
    only: Option<u32>,
    filter: &str,
) -> Result<(), Error> {
    for part in parts_to_run(parts, only)? {
        exec(
            ch,
            &format!(
                "INSERT INTO {batch}
                 SELECT * FROM wpa_states(d_from = '{day}', d_to = '{day}', parts = {parts}, part = {part})
                 WHERE {filter}"
            ),
        )
        .await?;
    }
    Ok(())
}

async fn totals(ch: &clickhouse::Client, day: &Day) -> Result<Totals, Error> {
    Ok(ch
        .query_raw(&format!(
            "SELECT toInt64(ifNull((SELECT sum(n) FROM wpa_counts WHERE day = '{day}'), 0)) AS counted,
                    toInt64(ifNull((SELECT sum(purchases) FROM wpa_matches FINAL WHERE day = '{day}' AND valid = 1), 0)) AS purchases,
                    toUInt64(ifNull((SELECT count() FROM wpa_matches FINAL WHERE day = '{day}'), 0)) AS matches"
        ))
        .fetch_one()
        .await?)
}

/// Deletes `day` and counts it again in `parts` parts by match id, until the counted purchases
/// equal the purchases of the day's valid matches. Matches the live ingest counted since the delete
/// are skipped.
pub(crate) async fn repair(
    ch: &clickhouse::Client,
    day: &Day,
    parts: u32,
    only: Option<u32>,
) -> Result<(), Error> {
    for attempt in 1..=REPAIR_ATTEMPTS {
        for table in ["wpa_counts", "wpa_wp_daily", "wpa_matches"] {
            exec(ch, &format!("DELETE FROM {table} WHERE day = '{day}'")).await?;
        }
        let filter =
            format!("match_id NOT IN (SELECT match_id FROM wpa_matches WHERE day = '{day}')");
        insert_day(ch, "wpa_match_batch", day, parts, only, &filter).await?;
        let t = totals(ch, day).await?;
        if t.counted == t.purchases {
            info!("{day}: {} matches, {} purchases", t.matches, t.purchases);
            return Ok(());
        }
        warn!(
            "{day} (attempt {attempt}): counted {} purchases, its matches have {}; repairing again",
            t.counted, t.purchases
        );
    }
    Err(Error::Invalid(format!(
        "{day}: counts still differ after {REPAIR_ATTEMPTS} repairs"
    )))
}

/// Counts every day from `to` back to `from` (newest first, since the age decay weighs recent
/// days most): the matches inserted before `mv_wpa_ingest` existed that are not counted yet.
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
        let filter = format!(
            "created_at < {BEFORE_INGEST}
             AND match_id NOT IN (SELECT match_id FROM wpa_matches WHERE day = '{day}')"
        );
        insert_day(ch, "wpa_match_batch", day, parts, only, &filter).await?;
        let t = totals(ch, day).await?;
        if t.counted != t.purchases {
            return Err(Error::Invalid(format!(
                "{day}: counted {} purchases, its matches have {}: wpa-tool repair --day {day}",
                t.counted, t.purchases
            )));
        }
        info!("{day}: {} matches, {} purchases", t.matches, t.purchases);
    }
    Ok(())
}

/// Days the owned-item counters keep (`OWNED_DAYS` plus a week in the generator), newest first.
const OWNED_WINDOW_DAYS: u32 = 69;
/// Matches per insert into `wpa_owned_batch` (bounds memory).
const OWNED_PART_MATCHES: u64 = 30_000;

#[derive(Debug, Row, Deserialize)]
struct Pending {
    pending_day: String,
    matches: u64,
}

/// Counts the owned-item counters of every match of the last `OWNED_WINDOW_DAYS` days that
/// `wpa_matches` counted (valid) and `wpa_owned_matches` not yet, newest day first. Insert-only and
/// idempotent: a match is counted once, whenever it arrives. Not run twice at the same time.
pub(crate) async fn count_owned(ch: &clickhouse::Client) -> Result<u64, Error> {
    let pending: Vec<Pending> = ch
        .query_raw(&format!(
            "SELECT toString(day) AS pending_day, count() AS matches FROM wpa_matches
             WHERE day >= today() - {OWNED_WINDOW_DAYS} AND valid = 1
               AND match_id NOT IN (SELECT match_id FROM wpa_owned_matches WHERE day >= today() - {OWNED_WINDOW_DAYS})
             GROUP BY pending_day ORDER BY pending_day DESC"
        ))
        .fetch_all()
        .await?;
    let mut counted: u64 = 0;
    for p in pending {
        let day = Day::parse(&p.pending_day)?;
        let parts = u32::try_from(p.matches.div_ceil(OWNED_PART_MATCHES).max(1))
            .map_err(|e| Error::Invalid(format!("{day}: too many parts: {e}")))?;
        for part in 0..parts {
            exec(
                ch,
                &format!(
                    "INSERT INTO wpa_owned_batch
                     SELECT * FROM wpa_owned_states(d_from = '{day}', d_to = '{day}', parts = {parts}, part = {part})"
                ),
            )
            .await?;
        }
        info!("{day}: counted the held items of {} matches", p.matches);
        counted = counted.saturating_add(p.matches);
    }
    Ok(counted)
}
