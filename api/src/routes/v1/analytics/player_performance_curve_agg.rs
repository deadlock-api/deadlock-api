//! Pre-aggregated player performance curves for requests without player-level filters.
//!
//! A hero-less curve over a season reads every player row in the window (42.8M rows / ~62 GiB
//! for 67 days) and timed out at 20 s. `player_performance_curve_agg_v2` holds, per day, game
//! mode, match mode, badge, 5-minute duration bucket and time key, the exact integer
//! sum, sum of squares and count of every metric, so avg and std come out identical to the base
//! query (up to float rounding). Full days are read from it; the partial days at the edges of
//! the requested window are aggregated from `match_player` on the fly.
//!
//! Hero-filtered requests read `player_performance_curve_hero_agg` instead: the same sums with
//! `hero_id` in the grain (~30x the rows). Without it, a 30-day single-hero curve read ~4M rows /
//! ~6 GB of stats arrays through the hero projection (~28 CPU-s, 5-22 s); from the hero rollup a
//! day of one hero is ~40k rows. Requests with other player-level filters keep the base table.
//!
//! Both tables are rebuilt day by day by [`crate::services::cohort_agg_refresh`].

use itertools::Itertools as _;

use super::common_filters::{
    MatchInfoFilters, SOULS_VIEW, id_list, is_non_empty, join_filters, rollup_badge_filters,
};
use super::player_performance_curve::{PlayerPerformanceCurveQuery, curve_metrics};
use super::power_up_buffs::{PERMANENT_BUFF_TIMES, PERMANENT_BUFFS_AT_TICKS};
use super::rollup_window::{DAY_S, DaySplit};
use crate::utils::match_modes::{GameMode, MatchMode};

pub(crate) const AGG_TABLE: &str = "default.player_performance_curve_agg_v2";
pub(crate) const AGG_STAGING: &str = "default.player_performance_curve_agg_v2_staging";
/// [`AGG_TABLE`] with `hero_id` in the grain, for hero-filtered requests.
pub(crate) const HERO_AGG_TABLE: &str = "default.player_performance_curve_hero_agg";
pub(crate) const HERO_AGG_STAGING: &str = "default.player_performance_curve_hero_agg_staging";
/// Days the refresh job keeps in both tables; older days are dropped.
pub(crate) const AGG_HORIZON_DAYS: u32 = 180;

/// Width of a duration bucket. Duration filters that are multiples of it can be served.
const DURATION_BUCKET_S: u64 = 300;
/// Marks a stats tick that is not one of the absolute-time sample points.
const NO_TIME: &str = "4294967295";

/// The absolute-time sample points: every 3 minutes up to 15, then every 5 minutes. Keep in
/// sync with the `resolution = 0` filter of the base query.
fn absolute_time_filter(t: &str) -> String {
    format!("{t} >= 180 AND (({t} <= 900 AND {t} % 180 = 0) OR ({t} > 900 AND {t} % 300 = 0))")
}

/// Percent of the match a stats tick falls into, 0-100. Bucketing it with
/// `intDiv(pct, resolution) * resolution` gives the base query's buckets.
pub(super) fn percent_of_match(t: &str) -> String {
    format!("toUInt32(floor({t} / duration_s * 100))")
}

/// Position of a tick in the match from its whole percent `pct`: the middle of that percent,
/// except for the final tick, which is at exactly 100. The agg table only keeps whole percents,
/// so the base query uses this as well to give the same `game_time_avg`.
pub(super) fn percent_position(pct: &str) -> String {
    format!("if({pct} = 100, 100, {pct} + 0.5)")
}

/// Per tick metric arrays and buff counts of one `match_player` row, plus `extra` columns.
fn tick_arrays(extra: &str) -> String {
    let arrays: String = curve_metrics()
        .format_with("", |(name, column), f| {
            f(&format_args!(", {column} AS {name}_arr"))
        })
        .to_string();
    format!(
        "{extra}{arrays},
        {PERMANENT_BUFF_TIMES} AS buff_times, notEmpty(buff_times) AS has_buff_timings,
        {PERMANENT_BUFFS_AT_TICKS} AS permanent_buffs_arr"
    )
}

/// `ARRAY JOIN` list zipping the metric arrays into one row per tick.
fn tick_array_join() -> String {
    let join: String = curve_metrics()
        .format_with("", |(name, _), f| {
            f(&format_args!(", {name}_arr AS {name}"))
        })
        .to_string();
    format!("{join}, permanent_buffs_arr AS permanent_buffs")
}

/// Sum, sum of squares and count aggregates, in the column order of the agg table.
fn sum_aggregates() -> String {
    let mut sums: String = core::iter::once("count() AS n".to_owned())
        .chain(curve_metrics().map(|(name, _)| {
            format!(
                ",\n    sum(toUInt64({name})) AS {name}_sum, sum(toUInt64({name}) * {name}) AS {name}_sq"
            )
        }))
        .collect();
    sums.push_str(
        ",\n    countIf(has_buff_timings) AS permanent_buffs_n,
    sumIf(toUInt64(permanent_buffs), has_buff_timings) AS permanent_buffs_sum,
    sumIf(toUInt64(permanent_buffs) * permanent_buffs, has_buff_timings) AS permanent_buffs_sq",
    );
    sums
}

/// The rows of the agg table for the matches selected by `since_clause`, in its column order.
/// Every tick appears twice: once under its absolute game time (only the sample points) and
/// once under its percent of the match (`relative`).
pub(crate) fn agg_select_body(since_clause: &str) -> String {
    rollup_rows(since_clause, false)
}

/// The rows of the hero agg table ([`HERO_AGG_TABLE`]) for the matches selected by
/// `since_clause`, in its column order: [`agg_select_body`]'s, with `hero_id` after `day`.
pub(crate) fn hero_agg_select_body(since_clause: &str) -> String {
    rollup_rows(since_clause, true)
}

fn rollup_rows(since_clause: &str, by_hero: bool) -> String {
    let (hero_array, hero_column, hero_key) = if by_hero {
        (", hero_id", "\n    hero_id,", " hero_id,")
    } else {
        ("", "", "")
    };
    let arrays = tick_arrays(&format!(
        "{hero_array}, game_mode, match_mode, start_time, average_badge"
    ));
    let join = tick_array_join();
    let sums = sum_aggregates();
    let absolute = absolute_time_filter("t");
    let percent = percent_of_match("t");
    format!(
        "SELECT
    game_mode,
    match_mode,
    toDate(start_time) AS day,{hero_column}
    ifNull(average_badge, 0) AS least_badge,
    ifNull(average_badge, 65535) AS greatest_badge,
    toUInt16(intDiv(duration_s, {DURATION_BUCKET_S})) AS duration_bucket,
    duration_s % {DURATION_BUCKET_S} = 0 AS duration_on_edge,
    relative,
    game_time,
    {sums}
FROM (
    SELECT duration_s{arrays},
        arrayMap(t -> if({absolute}, t, {NO_TIME}), stats.time_stamp_s) AS absolute_times,
        arrayMap(t -> {percent}, stats.time_stamp_s) AS percent_times
    FROM {SOULS_VIEW}
    WHERE match_mode IN ('Ranked', 'Unranked')
        AND {since_clause}
        AND duration_s > 0
        AND account_id != 0
)
ARRAY JOIN [false, true] AS relative
ARRAY JOIN if(relative, percent_times, absolute_times) AS game_time{join}
WHERE game_time != {NO_TIME}
GROUP BY game_mode, match_mode, day,{hero_key} least_badge, greatest_badge, duration_bucket, duration_on_edge, relative, game_time"
    )
}

/// How a request is split between the agg table and `match_player`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AggPlan {
    /// First full UTC day read from the agg table (unix seconds of its midnight).
    pub(super) first_day: i64,
    /// Midnight after the last full day read from the agg table.
    pub(super) end_day: i64,
    /// Partial-day windows `[from, to]` (inclusive) read from `match_player`.
    edges: Vec<(i64, i64)>,
    /// Whether the request filters by hero and reads [`HERO_AGG_TABLE`].
    by_hero: bool,
}

impl AggPlan {
    /// The agg table the full days are read from.
    pub(super) const fn table(&self) -> &'static str {
        if self.by_hero {
            HERO_AGG_TABLE
        } else {
            AGG_TABLE
        }
    }

    /// Days the agg table must have been built for: every full day before today. Today's
    /// partition may still be missing right after midnight; it then simply lacks the newest
    /// matches, like any agg row between two refreshes.
    pub(super) fn required_days(&self, now: i64) -> (i64, i64) {
        (
            self.first_day,
            self.end_day
                .min(now.div_euclid(DAY_S).saturating_mul(DAY_S)),
        )
    }
}

/// Splits `query` into full days for the agg table and edge windows for `match_player`, or
/// `None` when the agg tables cannot answer it: player-level filters other than heroes, match id
/// filters, match modes outside Ranked/Unranked, duration filters off the bucket grid, a window
/// older than the horizon, or no full day in the window. Hero filters read [`HERO_AGG_TABLE`].
/// Expects rounded timestamps.
pub(super) fn plan(query: &PlayerPerformanceCurveQuery, now: i64) -> Option<AggPlan> {
    let has_player_filters = is_non_empty(query.account_ids.as_deref())
        || is_non_empty(query.include_item_ids.as_deref())
        || is_non_empty(query.exclude_item_ids.as_deref())
        || is_non_empty(query.ability_order_prefix.as_deref())
        || is_non_empty(query.ability_unlock_order_prefix.as_deref())
        || query.hero_build_id.is_some()
        || query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some();
    let on_grid = |d: Option<u64>| d.is_none_or(|d| d % DURATION_BUCKET_S == 0);
    if has_player_filters
        || !MatchMode::is_agg_servable(query.match_mode.as_deref())
        || !on_grid(query.min_duration_s)
        || !on_grid(query.max_duration_s)
    {
        return None;
    }
    let DaySplit {
        first_day,
        end_day,
        edges,
    } = DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp)?;
    let today = now.div_euclid(DAY_S).saturating_mul(DAY_S);
    let horizon_start =
        today.saturating_sub(i64::from(AGG_HORIZON_DAYS.saturating_sub(1)).saturating_mul(DAY_S));
    let end_day = end_day.unwrap_or_else(|| today.saturating_add(DAY_S));
    if first_day < horizon_start || end_day <= first_day {
        return None;
    }
    Some(AggPlan {
        first_day,
        end_day,
        edges,
        by_hero: is_non_empty(query.hero_ids.as_deref()),
    })
}

/// The base query's badge and duration filters, rewritten for the agg table's columns.
fn agg_filters(query: &PlayerPerformanceCurveQuery) -> String {
    let badge_filters = join_filters(&rollup_badge_filters(
        query.min_average_badge,
        query.max_average_badge,
    ));
    let min_filter = query
        .min_duration_s
        .map_or_default(|min| format!(" AND duration_bucket >= {}", min / DURATION_BUCKET_S));
    let max_filter = query.max_duration_s.map_or_default(|max| {
        let bucket = max / DURATION_BUCKET_S;
        format!(
            " AND (duration_bucket < {bucket} OR (duration_bucket = {bucket} AND duration_on_edge))"
        )
    });
    format!("{badge_filters}{min_filter}{max_filter}")
}

/// Re-summed agg columns, and the avg and std of every metric computed from them.
fn summed_and_output() -> (String, String) {
    let mut summed: String = core::iter::once("sum(n) AS n".to_owned())
        .chain(curve_metrics().map(|(name, _)| {
            format!(", sum({name}_sum) AS {name}_sum, sum({name}_sq) AS {name}_sq")
        }))
        .collect();
    let output: String = curve_metrics()
        .format_with("", |(name, _), f| {
            f(&format_args!(
                ",\n    {name}_sum / n AS {name}_avg,\n    \
                 sqrt(greatest({name}_sq / n - pow({name}_sum / n, 2), 0)) AS {name}_std"
            ))
        })
        .to_string();
    summed.push_str(
        ", sum(permanent_buffs_n) AS permanent_buffs_n, \
         sum(permanent_buffs_sum) AS permanent_buffs_sum, sum(permanent_buffs_sq) AS permanent_buffs_sq",
    );
    (summed, output)
}

/// Builds the curve from the agg table's full days plus `match_player` for the edge windows.
/// Same output columns as the base query.
pub(super) fn build_agg_query(query: &PlayerPerformanceCurveQuery, plan: &AggPlan) -> String {
    let resolution = query.resolution.unwrap_or(10);
    let game_mode_filter = GameMode::sql_filter(query.game_mode.as_deref());
    let match_mode_filter = MatchMode::sql_filter(query.match_mode.as_deref());

    let (summed, output) = summed_and_output();

    let (agg_time, agg_position) = if resolution == 0 {
        ("game_time".to_owned(), "game_time".to_owned())
    } else {
        (
            format!("intDiv(game_time, {resolution}) * {resolution}"),
            percent_position("game_time"),
        )
    };
    let relative = resolution != 0;
    // Hero requests read only their heroes' rows, from the hero agg table and, for the edges,
    // through the hero projection of `match_player`.
    let hero_filter = match query.hero_ids.as_deref() {
        Some(hero_ids) if plan.by_hero => format!(" AND hero_id IN ({})", id_list(hero_ids)),
        _ => String::new(),
    };
    // Without a bucket the SQL stays as it was before bucketing existed: the result cache keys on it.
    let agg_bucket = query
        .bucket
        .agg_expr()
        .map_or_default(|expr| format!("{expr} AS bucket, "));
    let bucket_key = if query.bucket.agg_expr().is_some() {
        "bucket, "
    } else {
        ""
    };
    let mut parts = vec![format!(
        "SELECT {agg_bucket}toUInt32({agg_time}) AS gt, {summed}, sum(agg.n * {agg_position}) AS position_sum
        FROM {table} AS agg
        WHERE relative = {relative}
            AND day >= toDate({first_day}) AND day < toDate({end_day})
            AND {match_mode_filter}
            AND {game_mode_filter}{filters}{hero_filter}
        GROUP BY {bucket_key}gt",
        table = plan.table(),
        first_day = plan.first_day,
        end_day = plan.end_day,
        filters = agg_filters(query),
    )];

    parts.extend(edge_parts(query, plan, resolution, &hero_filter));

    // Without a hero filter the planner would pick a hero-led projection for the edges and read
    // all of it; with one, the hero projection is what keeps them cheap.
    let settings = if plan.by_hero {
        "log_comment = 'player_performance_curve_hero_agg', apply_patch_parts = 0"
    } else {
        "log_comment = 'player_performance_curve_agg', apply_patch_parts = 0, optimize_use_projections = 0"
    };
    format!(
        "
    SELECT
    {bucket_key}toUInt32(gt) AS game_time{output},
    if(permanent_buffs_n = 0, NULL, permanent_buffs_sum / permanent_buffs_n) AS permanent_buffs_avg,
    if(permanent_buffs_n = 0, NULL, sqrt(greatest(permanent_buffs_sq / permanent_buffs_n - pow(permanent_buffs_sum / permanent_buffs_n, 2), 0))) AS permanent_buffs_std,
    position_sum / n AS game_time_avg,
    n AS samples
    FROM (
        SELECT {bucket_key}gt, {summed}, sum(position_sum) AS position_sum
        FROM (
        {parts}
        )
        GROUP BY {bucket_key}gt
    )
    ORDER BY {bucket_key}game_time
    SETTINGS {settings}
    ",
        parts = parts.join("\n        UNION ALL\n        "),
    )
}

/// The `match_player` parts of [`build_agg_query`] for the partial-day edges of `plan`, in the
/// columns of the agg table's part.
fn edge_parts(
    query: &PlayerPerformanceCurveQuery,
    plan: &AggPlan,
    resolution: u8,
    hero_filter: &str,
) -> Vec<String> {
    let game_mode_filter = GameMode::sql_filter(query.game_mode.as_deref());
    let match_mode_filter = MatchMode::sql_filter(query.match_mode.as_deref());
    let mut parts = Vec::with_capacity(plan.edges.len());
    let (edge_time, edge_position, edge_filter) = if resolution == 0 {
        (
            "timestamp_s".to_owned(),
            "timestamp_s".to_owned(),
            format!("WHERE {}", absolute_time_filter("timestamp_s")),
        )
    } else {
        (
            format!(
                "intDiv({}, {resolution}) * {resolution}",
                percent_of_match("timestamp_s")
            ),
            percent_position(&percent_of_match("timestamp_s")),
            String::new(),
        )
    };
    let (edge_bucket, bucket_key) = query.bucket.base_expr().map_or_else(
        || (String::new(), ""),
        |expr| (format!(", {expr} AS bucket"), "bucket, "),
    );
    let arrays = tick_arrays(", stats.time_stamp_s AS timestamp_s");
    let join = tick_array_join();
    let sums = sum_aggregates();
    for &(from, to) in &plan.edges {
        let info_filters = MatchInfoFilters {
            min_unix_timestamp: Some(from),
            max_unix_timestamp: Some(to),
            min_match_id: None,
            max_match_id: None,
            ..query.match_info()
        }
        .build();
        parts.push(format!(
            "SELECT {bucket_key}toUInt32({edge_time}) AS gt, {sums}, sum({edge_position}) AS position_sum
        FROM (
            SELECT duration_s{edge_bucket}{arrays}
            FROM {SOULS_VIEW}
            WHERE {match_mode_filter}
                AND {game_mode_filter}
                AND duration_s > 0{info_filters}{hero_filter}
        )
        ARRAY JOIN timestamp_s{join}
        {edge_filter}
        GROUP BY {bucket_key}gt"
        ));
    }
    parts
}

/// Days in `[from, to)` (unix midnights) the refresh job has built of `table`, from its state
/// table.
pub(super) fn built_days_query(table: &str, from: i64, to: i64) -> String {
    format!(
        "SELECT count() FROM {state} FINAL
        WHERE table_name = '{table}' AND day >= toDate({from}) AND day < toDate({to})
        SETTINGS log_comment = 'player_performance_curve_agg_coverage', apply_patch_parts = 0",
        state = crate::services::cohort_agg_refresh::STATE_TABLE,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::proptest_utils::{assert_parses, assert_valid_sql};

    const NOW: i64 = 1_791_200_000; // 2026-10-05 11:33:20 UTC
    const TODAY: i64 = NOW - NOW % DAY_S;

    fn query(min: Option<i64>, max: Option<i64>) -> PlayerPerformanceCurveQuery {
        PlayerPerformanceCurveQuery {
            resolution: Some(0),
            min_unix_timestamp: min,
            max_unix_timestamp: max,
            ..Default::default()
        }
    }

    #[test]
    fn open_window_reads_full_days_and_the_partial_first_day() {
        // Season start 17:00 UTC, 67 days ago.
        let min = TODAY - 67 * DAY_S + 17 * 3600;
        let plan = plan(&query(Some(min), None), NOW).unwrap();
        assert_eq!(plan.first_day, TODAY - 66 * DAY_S);
        assert_eq!(plan.end_day, TODAY + DAY_S);
        assert_eq!(plan.edges, vec![(min, TODAY - 66 * DAY_S - 1)]);
        assert_eq!(plan.required_days(NOW), (TODAY - 66 * DAY_S, TODAY));
    }

    #[test]
    fn closed_window_reads_both_partial_days() {
        let min = TODAY - 10 * DAY_S + 3600;
        let max = TODAY - 2 * DAY_S + 5 * 3600;
        let plan = plan(&query(Some(min), Some(max)), NOW).unwrap();
        assert_eq!(plan.first_day, TODAY - 9 * DAY_S);
        assert_eq!(plan.end_day, TODAY - 2 * DAY_S);
        assert_eq!(
            plan.edges,
            vec![(min, TODAY - 9 * DAY_S - 1), (TODAY - 2 * DAY_S, max)]
        );
    }

    #[test]
    fn day_aligned_window_needs_no_edges() {
        // `round_timestamps` makes `max` an hour boundary; midnight - 1 s is the last second.
        let plan = plan(
            &query(Some(TODAY - 5 * DAY_S), Some(TODAY - DAY_S - 1)),
            NOW,
        )
        .unwrap();
        assert_eq!(plan.edges, vec![]);
        assert_eq!(plan.end_day, TODAY - DAY_S);
    }

    #[test]
    fn unservable_requests_use_the_base_table() {
        // Today counts as a full day of an open window; the hour before it is an edge.
        assert_eq!(
            plan(&query(Some(TODAY - 3600), None), NOW).map(|p| p.edges.len()),
            Some(1)
        );
        // Less than a full day.
        assert!(plan(&query(Some(TODAY + 3600), None), NOW).is_none());
        // Older than the horizon.
        assert!(plan(&query(Some(0), None), NOW).is_none());
        let mut q = query(Some(TODAY - 5 * DAY_S), None);
        q.hero_ids = Some(vec![7]);
        q.account_ids = Some(vec![42]);
        assert!(plan(&q, NOW).is_none());
        let mut q = query(Some(TODAY - 5 * DAY_S), None);
        q.max_duration_s = Some(2000);
        assert!(plan(&q, NOW).is_none());
        let mut q = query(Some(TODAY - 5 * DAY_S), None);
        q.match_mode = Some(vec![MatchMode::PrivateLobby]);
        assert!(plan(&q, NOW).is_none());
    }

    #[test]
    fn agg_sql_is_valid() {
        assert_parses(&agg_select_body("start_time >= now() - INTERVAL 1 DAY"));
        for resolution in [0, 5] {
            let mut q = query(Some(TODAY - 10 * DAY_S + 3600), Some(TODAY - DAY_S + 3600));
            q.resolution = Some(resolution);
            q.min_average_badge = Some(50);
            q.max_duration_s = Some(2400);
            let plan = plan(&q, NOW).unwrap();
            assert_valid_sql(&build_agg_query(&q, &plan));
        }
        assert_valid_sql(&built_days_query(AGG_TABLE, TODAY - DAY_S, TODAY));
    }

    #[test]
    fn hero_requests_read_the_hero_agg_table() {
        let mut q = query(Some(TODAY - 10 * DAY_S + 3600), Some(TODAY - DAY_S + 3600));
        let hero_less = plan(&q, NOW).unwrap();
        assert_eq!(hero_less.table(), AGG_TABLE);
        let hero_less_sql = build_agg_query(&q, &hero_less);
        assert!(!hero_less_sql.contains("hero_id"));
        assert!(hero_less_sql.contains("optimize_use_projections = 0"));

        q.hero_ids = Some(vec![7, 15]);
        let by_hero = plan(&q, NOW).unwrap();
        assert_eq!(by_hero.table(), HERO_AGG_TABLE);
        assert_eq!(by_hero.edges, hero_less.edges);
        let sql = build_agg_query(&q, &by_hero);
        assert_valid_sql(&sql);
        assert!(sql.contains(&format!("FROM {HERO_AGG_TABLE} AS agg")));
        // The full days and both partial-day edges.
        assert_eq!(sql.matches("AND hero_id IN (7, 15)").count(), 3);
        // The edges read the hero projection.
        assert!(!sql.contains("optimize_use_projections"));
        assert!(sql.contains("log_comment = 'player_performance_curve_hero_agg'"));
    }

    #[test]
    fn badge_bucket_groups_by_badge_then_game_time() {
        use crate::routes::v1::analytics::player_performance_curve::BucketQuery;

        for hero_ids in [None, Some(vec![27])] {
            let mut q = query(Some(TODAY - 10 * DAY_S + 3600), Some(TODAY - DAY_S + 3600));
            q.hero_ids = hero_ids;
            let unbucketed = build_agg_query(&q, &plan(&q, NOW).unwrap());
            assert!(!unbucketed.contains("bucket"));
            q.bucket = BucketQuery::AvgBadge;
            let sql = build_agg_query(&q, &plan(&q, NOW).unwrap());
            assert_valid_sql(&sql);
            assert!(sql.contains(
                "SELECT toUInt32(if(greatest_badge = 65535, 0, greatest_badge)) AS bucket, toUInt32(game_time) AS gt"
            ));
            // Both partial-day edges carry the badge from `match_player`.
            assert_eq!(
                sql.matches("SELECT bucket, toUInt32(timestamp_s) AS gt")
                    .count(),
                2
            );
            assert_eq!(
                sql.matches("SELECT duration_s, toUInt32(assumeNotNull(coalesce(average_badge, 0))) AS bucket, stats.time_stamp_s").count(),
                2
            );
            assert_eq!(sql.matches("GROUP BY bucket, gt").count(), 4);
            assert!(sql.contains("SELECT\n    bucket, toUInt32(gt) AS game_time"));
            assert!(sql.contains("ORDER BY bucket, game_time"));
        }
    }

    #[test]
    fn hero_rollup_rows_add_hero_id_after_day() {
        let body = hero_agg_select_body("start_time >= now() - INTERVAL 1 DAY");
        assert_parses(&body);
        assert!(
            body.contains("toDate(start_time) AS day,\n    hero_id,\n    ifNull(average_badge, 0)")
        );
        assert!(body.contains("GROUP BY game_mode, match_mode, day, hero_id, least_badge,"));
        assert!(body.contains("SELECT duration_s, hero_id, game_mode, match_mode"));
        let plain = agg_select_body("TRUE");
        assert!(!plain.contains("hero_id"));
    }
}
