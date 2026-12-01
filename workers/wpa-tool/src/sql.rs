//! SQL shared by the calibration and the rebuild. The bucketing and the win-probability cells must
//! match the generated `mv_wpa_wp_daily` exactly (the rebuild writes rows next to the ones it writes):
//! a key is `sign(x) * (number of the minute's edges below |x|)`, the objective and dead-player
//! balances are clipped, and level L keys the first L of (minute, net worth, item value,
//! objectives, dead players), the dropped keys being -1 (minute) and -128.

use crate::day::Day;

/// Objective balance clip (`OBJ_CLIP` in the generator).
const OBJ_CLIP: i8 = 6;
/// Dead-player balance clip (`DEAD_CLIP` in the generator).
const DEAD_CLIP: i8 = 4;
/// Levels of the win-probability chain: level L keys the first L of the five keys.
pub(crate) const LEVELS: u8 = 6;

/// Raw grid samples (one per game minute and team view) of a day's matches, part `part` of
/// `parts` by match id: `day`, `match_id`, `view`, `tb` (minute), `nw` / `hd` (net-worth and item-value lead
/// of the team), obj / dead (clipped balances), won.
pub(crate) fn grid(day: &Day, parts: u32, part: u32) -> String {
    format!(
        "SELECT toDate(start_time, 'UTC') AS day, match_id, toUInt8(view) AS view, toInt16(intDiv(t, 60)) AS tb,
       if(view = 0, 1, -1) AS sg, sg * nw0 AS nw, sg * held0 AS hd,
       toInt8(greatest(-{OBJ_CLIP}, least({OBJ_CLIP}, sg * obj0))) AS obj,
       toInt8(greatest(-{DEAD_CLIP}, least({DEAD_CLIP}, sg * dead0))) AS dead,
       toUInt8(if(view = 0, team0_won, 1 - team0_won)) AS won
FROM
(
    SELECT match_id, start_time, team0_won, valid, g_t, g_nw, g_held, g_obj, g_dead
    FROM wpa_states(d_from = '{day}', d_to = '{day}', parts = {parts}, part = {part})
)
ARRAY JOIN g_t AS t, g_nw AS nw0, g_held AS held0, g_obj AS obj0, g_dead AS dead0
ARRAY JOIN [0, 1] AS view
WHERE valid = 1"
    )
}

/// Grid samples (rows of `grid`, a table or subquery) bucketed with the edges in `edges` (a
/// table shaped like `wpa_edges`). A minute without edges puts every lead in bucket 0, as the
/// dictionary default does in the materialized views.
pub(crate) fn bucketed(grid: &str, edges: &str) -> String {
    format!(
        "SELECT g.day AS day, g.match_id AS match_id, g.view AS view, g.tb AS tb, g.won AS won,
       toInt8(sign(g.nw) * arrayCount(x -> abs(g.nw) > x, e.nw)) AS nw_b,
       toInt8(sign(g.hd) * arrayCount(x -> abs(g.hd) > x, e.hd)) AS hd_b,
       g.obj AS obj_b, g.dead AS dead_b
FROM {grid} AS g
LEFT JOIN (SELECT toInt16(tb) AS tb, nw, hd FROM {edges} FINAL) AS e ON e.tb = g.tb"
    )
}

/// The cell keys of level `level` (a column): the first `level` keys, the others dropped.
const fn level_keys() -> &'static str {
    "toUInt8(level) AS lv, toInt16(if(level >= 1, tb, -1)) AS k_tb, toInt8(if(level >= 2, nw_b, -128)) AS k_nw,
       toInt8(if(level >= 3, hd_b, -128)) AS k_hd, toInt8(if(level >= 4, obj_b, -128)) AS k_obj,
       toInt8(if(level >= 5, dead_b, -128)) AS k_dead"
}

/// Distinct matches of a cell without a distinct count: from level 1 on, a match has one sample per
/// team view in a cell's minute, and its two views share the cell only when every key of the level
/// besides the minute is 0 (the views' keys are negatives of each other). So m = samples - the
/// team-1 samples whose keys are all 0. Level 0 (one cell) counts its matches.
const DISTINCT_MATCHES: &str = "if(level = 0, uniqExactIf(match_id, level = 0),
           count() - countIf(view = 1 AND level >= 1 AND (level < 2 OR nw_b = 0) AND (level < 3 OR hd_b = 0)
                             AND (level < 4 OR obj_b = 0) AND (level < 5 OR dead_b = 0)))";

/// Win-probability counter rows of bucketed samples, per day: the rows `mv_wpa_wp_daily` writes
/// (`day, level, tb, nw_b, hd_b, obj_b, dead_b, pts, wins, m`).
pub(crate) fn wp_daily_rows(bucketed: &str) -> String {
    format!(
        "SELECT day, {keys}, toInt64(count()) AS pts, toInt64(sum(won)) AS wins, toInt64({DISTINCT_MATCHES}) AS m
FROM ({bucketed})
ARRAY JOIN range({LEVELS}) AS level
GROUP BY day, level, lv, k_tb, k_nw, k_hd, k_obj, k_dead",
        keys = level_keys()
    )
}

/// The cells of a training set (no day): level, the keys, pts, wins and m as Float64.
pub(crate) fn cells(bucketed: &str) -> String {
    format!(
        "SELECT {keys}, toFloat64(count()) AS pts, toFloat64(sum(won)) AS wins, toFloat64({DISTINCT_MATCHES}) AS m
FROM ({bucketed})
ARRAY JOIN range({LEVELS}) AS level
GROUP BY level, lv, k_tb, k_nw, k_hd, k_obj, k_dead",
        keys = level_keys()
    )
}

/// Held-out log loss of bucketed test samples against the training cells in `cells` (a table
/// with the columns of `cells`), for each smoothing k in `ks`: the win probability walks the
/// chain from the coarsest level, shrinking each level's win rate toward the previous estimate
/// with k pseudo-matches (as in `mv_wpa_counts`). One row: the losses in the order of `ks`, and
/// the number of test samples.
pub(crate) fn log_loss(test: &str, cells: &str, ks: &[f64]) -> String {
    let keys = ["tb", "nw_b", "hd_b", "obj_b", "dead_b"];
    let cell_keys = ["k_tb", "k_nw", "k_hd", "k_obj", "k_dead"];
    let mut joins = Vec::new();
    for (level, n) in (1..LEVELS).zip(1..) {
        let cols: Vec<(&str, &str)> = keys.iter().copied().zip(cell_keys).take(n).collect();
        let select = cols
            .iter()
            .map(|(c, k)| format!("{k} AS {c}"))
            .collect::<Vec<_>>()
            .join(", ");
        let on = cols
            .iter()
            .map(|(c, _)| format!("c{level}.{c} = b.{c}"))
            .collect::<Vec<_>>()
            .join(" AND ");
        joins.push(format!(
            "LEFT JOIN (SELECT {select}, pts, wins, m FROM {cells} WHERE lv = {level}) AS c{level} ON {on}"
        ));
    }
    let chain = (0..LEVELS)
        .map(|l| format!("(c{l}.pts, c{l}.wins, c{l}.m)"))
        .collect::<Vec<_>>()
        .join(", ");
    let ks = ks
        .iter()
        .map(|k| format!("toFloat64({k})"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT avgForEach(l) AS losses, count() AS samples
FROM
(
    SELECT arrayMap(kk -> least(greatest(arrayFold((acc, v) -> if(v.3 > 0, (v.3 * (v.2 / v.1) + kk * acc) / (v.3 + kk), acc),
                                                   chain, toFloat64(0.5)), 1e-6), 1 - 1e-6), [{ks}]) AS ps,
           arrayMap(p -> -(b.won * log(p) + (1 - b.won) * log(1 - p)), ps) AS l,
           [{chain}] AS chain
    FROM ({test}) AS b
    CROSS JOIN (SELECT pts, wins, m FROM {cells} WHERE lv = 0) AS c0
    {joins}
)",
        joins = joins.join("\n    ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_reads_one_part_of_one_day() {
        let day = Day::parse("2026-11-03").unwrap();
        let sql = grid(&day, 8, 3);
        assert!(sql.contains(
            "wpa_states(d_from = '2026-11-03', d_to = '2026-11-03', parts = 8, part = 3)"
        ));
        assert!(sql.contains("least(6, sg * obj0)") && sql.contains("least(4, sg * dead0)"));
    }

    #[test]
    fn log_loss_joins_every_level_on_its_keys() {
        let sql = log_loss("SELECT 1", "cells", &[5.0, 20.0]);
        assert!(sql.contains("ON c1.tb = b.tb\n"));
        assert!(sql.contains(
            "ON c5.tb = b.tb AND c5.nw_b = b.nw_b AND c5.hd_b = b.hd_b AND c5.obj_b = b.obj_b AND c5.dead_b = b.dead_b"
        ));
        assert!(sql.contains("[toFloat64(5), toFloat64(20)]) AS ps"));
        assert!(!sql.contains("c6"));
    }
}
