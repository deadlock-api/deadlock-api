use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};
use strum::Display;
use tracing::debug;
use utoipa::{IntoParams, ToSchema};

use super::ROLLUP_STATE_SETTINGS;
use super::common_filters::{
    BucketQuery, MatchScope, PlayerFilters, SOULS_VIEW, account_match_prefilter,
    filter_protected_accounts, is_non_empty, join_filters, round_timestamps,
};
use super::rollup_window::{Coverage, DaySplit, EdgeRows, Rollup, RollupFilters};
use crate::context::AppState;
use crate::error::APIResult;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{comma_separated_deserialize_option, default_last_month_timestamp};
use crate::utils::sql::{cached_ch_query, impl_match_info};

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(crate) struct GameStatsQuery {
    /// Bucket allows you to group the stats by a specific field.
    #[serde(default)]
    #[param(inline)]
    bucket: GameStatsBucket,
    /// Comma-separated game modes. Valid values: `normal`, `street_brawl`. **Default:** `normal`.
    #[serde(
        default = "GameMode::default_list",
        deserialize_with = "GameMode::deserialize_list"
    )]
    #[param(value_type = Option<String>, default = "normal")]
    game_mode: Option<Vec<GameMode>>,
    /// Filter matches based on the match mode. Valid values: `unranked`, `private_lobby`, `coop_bot`, `ranked`, `server_test`, `tutorial`, `hero_labs`. **Default:** `ranked,unranked`.
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(
            strategy = "proptest::option::of(proptest::collection::vec(proptest::prelude::any::<crate::utils::match_modes::MatchMode>(), 0..=4))"
        )
    )]
    match_mode: Option<Vec<MatchMode>>,
    /// Filter matches based on their start time (Unix timestamp). **Default:** 30 days ago.
    #[serde(default = "default_last_month_timestamp")]
    #[param(default = default_last_month_timestamp)]
    min_unix_timestamp: Option<i64>,
    /// Filter matches based on their start time (Unix timestamp).
    max_unix_timestamp: Option<i64>,
    /// Filter matches based on their duration in seconds (up to 7000s).
    #[param(maximum = 7000)]
    min_duration_s: Option<u64>,
    /// Filter matches based on their duration in seconds (up to 7000s).
    #[param(maximum = 7000)]
    max_duration_s: Option<u64>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of *both* teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    /// Only works for `game_modes` with badge data (e.g. `normal`, not `street_brawl`).
    #[param(minimum = 0, maximum = 116)]
    min_average_badge: Option<u8>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of *both* teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    /// Only works for `game_modes` with badge data (e.g. `normal`, not `street_brawl`).
    #[param(minimum = 0, maximum = 116)]
    max_average_badge: Option<u8>,
    /// Filter matches based on their ID.
    min_match_id: Option<u64>,
    /// Filter matches based on their ID.
    max_match_id: Option<u64>,
    /// Filter players based on their final net worth.
    min_networth: Option<u64>,
    /// Filter players based on their final net worth.
    max_networth: Option<u64>,
    /// Comma separated list of hero ids to include. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[param(inline)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    hero_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to include (only players who have purchased these items). See more: <https://api.deadlock-api.com/v1/assets/items>
    #[param(inline)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    include_item_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to exclude (only players who have not purchased these items). See more: <https://api.deadlock-api.com/v1/assets/items>
    #[param(inline)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    exclude_item_ids: Option<Vec<u32>>,
    /// Comma separated list of ability ids: only players whose ability upgrade order starts with exactly this sequence (one entry per ability point spent, unlocks included; see `ability_unlock_order_prefix` to match only the unlock order). See more: <https://api.deadlock-api.com/v1/analytics/ability-order-stats>
    // Order matters, and repeated keys reach the API reordered: clients must send one `a,b` value.
    #[param(explode = false)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    ability_order_prefix: Option<Vec<u32>>,
    /// Comma separated list of ability ids: only players who unlocked (put their first point into) their abilities in exactly this order, e.g. `a,b` for players who unlocked `a` first and `b` second. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    // Order matters, and repeated keys reach the API reordered: clients must send one `a,b` value.
    #[param(explode = false)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    ability_unlock_order_prefix: Option<Vec<u32>>,
    /// Comma separated list of account ids to include
    #[param(inline, min_items = 1, max_items = 1_000)]
    #[serde(default, deserialize_with = "steam_id::de::account_ids_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    account_ids: Option<Vec<u32>>,
}

impl_match_info!(GameStatsQuery);

/// How game stats group their rows: [`BucketQuery`]'s match-level buckets, the match duration, or
/// the player's hero.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, Display, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub(crate) enum GameStatsBucket {
    /// No Bucketing
    #[default]
    NoBucket,
    /// Bucket By Max Average Badge Level (tier = first digits, subtier = last digit) of both teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    AvgBadge,
    /// Bucket By Start Time (Hour)
    StartTimeHour,
    /// Bucket By Start Time (Day)
    StartTimeDay,
    /// Bucket By Start Time (Week)
    StartTimeWeek,
    /// Bucket By Start Time (Month)
    StartTimeMonth,
    /// Bucket By Hero: one row per hero, with the hero id in `bucket`, the same as one request per
    /// hero with `hero_ids`. Combine with `hero_ids` to get only those heroes. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    Hero,
    /// Bucket By Match Duration, in 5-minute steps: the bucket is the step's start in seconds
    /// (`1200` for matches of 20 to 25 minutes), the same as one request per step with
    /// `min_duration_s=1200&max_duration_s=1499`.
    Duration,
}

impl GameStatsBucket {
    /// The shared match-level bucket, or `None` for the hero and duration buckets.
    const fn match_bucket(self) -> Option<BucketQuery> {
        match self {
            Self::NoBucket => Some(BucketQuery::NoBucket),
            Self::AvgBadge => Some(BucketQuery::AvgBadge),
            Self::StartTimeHour => Some(BucketQuery::StartTimeHour),
            Self::StartTimeDay => Some(BucketQuery::StartTimeDay),
            Self::StartTimeWeek => Some(BucketQuery::StartTimeWeek),
            Self::StartTimeMonth => Some(BucketQuery::StartTimeMonth),
            Self::Hero | Self::Duration => None,
        }
    }

    /// The bucket expression against `match_player`.
    const fn base_expr(self) -> &'static str {
        match self.match_bucket() {
            Some(bucket) => bucket.base_expr(),
            None if matches!(self, Self::Duration) => "toUInt32(intDiv(duration_s, 300) * 300)",
            None => "toUInt32(hero_id)",
        }
    }

    /// The bucket expression against `game_stats_agg`, or `None` when its grain can't express
    /// it: hourly buckets, heroes and durations (the rollup has no column for them).
    const fn mv_bucket_expr(self) -> Option<&'static str> {
        match self.match_bucket() {
            Some(bucket) => bucket.mv_bucket_expr(),
            None => None,
        }
    }
}

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct AnalyticsGameStats {
    pub bucket: u32,
    pub total_matches: u64,
    pub total_players: u64,
    pub avg_duration_s: f64,
    pub avg_kills: f64,
    pub avg_deaths: f64,
    pub avg_assists: f64,
    pub avg_kd_ratio: f64,
    pub avg_net_worth: f64,
    pub avg_last_hits: f64,
    pub avg_denies: f64,
    pub avg_player_damage: f64,
    pub avg_player_damage_taken: f64,
    pub avg_boss_damage: f64,
    pub avg_player_healing: f64,
    pub avg_accuracy: f64,
    pub avg_crit_rate: f64,
    pub avg_ending_level: f64,
    pub avg_gold_player: f64,
    pub avg_gold_player_orbs: f64,
    pub avg_gold_lane_creep: f64,
    pub avg_gold_lane_creep_orbs: f64,
    pub avg_gold_neutral_creep: f64,
    pub avg_gold_neutral_creep_orbs: f64,
    pub avg_gold_boss: f64,
    pub avg_gold_boss_orb: f64,
    pub avg_gold_treasure: f64,
    pub avg_gold_denied: f64,
    pub avg_gold_death_loss: f64,
    /// Average souls per player per match from assists (part of the hero kill souls)
    pub avg_gold_assists: f64,
    /// Average souls per player per match from the team bonus
    pub avg_gold_team_bonus: f64,
    /// Average souls per player per match from breakables (crates, statues)
    pub avg_gold_breakable: f64,
    /// Average souls per player per match from the Assassinate ability
    pub avg_gold_ability_assassinate: f64,
    /// Average souls per player per match from the Trophy Collector item
    pub avg_gold_item_trophy_collector: f64,
    /// Average souls per player per match from the Cultist Sacrifice item
    pub avg_gold_item_cultist_sacrifice: f64,
    /// Average souls per player per match from the Golden Goose Egg item
    pub avg_gold_item_goose_egg: f64,
    /// Average souls per player per match from the Scrooge's Ledger item
    pub avg_gold_item_scrooges_ledger: f64,
    /// Average souls per player per match from the Charity Kettle item
    pub avg_gold_item_charity_kettle: f64,
    /// Average souls per player per match from the Six Geese A Laying item
    pub avg_gold_item_six_geese_a_laying: f64,
    /// Average souls per player per match from the Naughty List item
    pub avg_gold_item_naughty_list: f64,
    pub avg_creep_damage: f64,
    pub avg_neutral_damage: f64,
    pub avg_self_healing: f64,
    pub avg_damage_mitigated: f64,
    pub avg_damage_absorbed: f64,
    pub avg_heal_prevented: f64,
    pub avg_creep_kills: f64,
    pub avg_neutral_kills: f64,
    pub avg_possible_creeps: f64,
    pub avg_max_health: f64,
    pub avg_weapon_power: f64,
    pub avg_tech_power: f64,
    pub avg_first_mid_boss_time_s: f64,
    pub avg_first_objective_destroyed_time_s: f64,
    pub mid_boss_kill_rate: f64,
    pub abandon_rate: f64,
    pub team0_wins: u64,
    pub team1_wins: u64,
    /// Average permanent buff (power-up) pickups per player per match. Buff types:
    /// <https://api.deadlock-api.com/v1/assets/misc-entities>
    pub avg_permanent_buffs: f64,
    /// Average permanent buff pickups per player per minute of match time.
    pub avg_permanent_buffs_per_min: f64,
    /// Average game time (seconds) of a player's first permanent buff pickup. Only matches
    /// since build 6712 (2026-09-29) record pickup times; `null` when the bucket has none.
    pub avg_first_permanent_buff_time_s: Option<f64>,
}

/// The `avg_*` response fields from `avg_duration_s` to `avg_tech_power`, in order, each with
/// the per-player-row `match_player` expression it averages. None of them is Nullable, so every
/// row counts: the rollup keeps their sums as `sum_*` and divides by its row count `n_rows`.
const AVERAGES: &[(&str, &str)] = &[
    ("duration_s", "duration_s"),
    ("kills", "kills"),
    ("deaths", "deaths"),
    ("assists", "assists"),
    ("kd_ratio", "kills / greatest(1, deaths)"),
    ("net_worth", "net_worth"),
    ("last_hits", "last_hits"),
    ("denies", "denies"),
    ("player_damage", "max_player_damage"),
    ("player_damage_taken", "max_player_damage_taken"),
    ("boss_damage", "max_boss_damage"),
    ("player_healing", "max_player_healing"),
    (
        "accuracy",
        "max_shots_hit / greatest(1, max_shots_hit + max_shots_missed)",
    ),
    // `hero_bullets_hit` already counts the crits.
    (
        "crit_rate",
        "max_hero_bullets_hit_crit / greatest(1, max_hero_bullets_hit)",
    ),
    ("ending_level", "max_level"),
    ("gold_player", "max_gold_player"),
    ("gold_player_orbs", "max_gold_player_orbs"),
    ("gold_lane_creep", "max_gold_lane_creep"),
    ("gold_lane_creep_orbs", "max_gold_lane_creep_orbs"),
    ("gold_neutral_creep", "max_gold_neutral_creep"),
    ("gold_neutral_creep_orbs", "max_gold_neutral_creep_orbs"),
    ("gold_boss", "max_gold_boss"),
    ("gold_boss_orb", "max_gold_boss_orb"),
    ("gold_treasure", "max_gold_treasure"),
    ("gold_denied", "max_gold_denied"),
    ("gold_death_loss", "max_gold_death_loss"),
    ("gold_assists", "max_gold_assists"),
    ("gold_team_bonus", "max_gold_team_bonus"),
    ("gold_breakable", "max_gold_breakable"),
    ("gold_ability_assassinate", "max_gold_ability_assassinate"),
    (
        "gold_item_trophy_collector",
        "max_gold_item_trophy_collector",
    ),
    (
        "gold_item_cultist_sacrifice",
        "max_gold_item_cultist_sacrifice",
    ),
    ("gold_item_goose_egg", "max_gold_item_goose_egg"),
    ("gold_item_scrooges_ledger", "max_gold_item_scrooges_ledger"),
    ("gold_item_charity_kettle", "max_gold_item_charity_kettle"),
    (
        "gold_item_six_geese_a_laying",
        "max_gold_item_six_geese_a_laying",
    ),
    ("gold_item_naughty_list", "max_gold_item_naughty_list"),
    ("creep_damage", "max_creep_damage"),
    ("neutral_damage", "max_neutral_damage"),
    ("self_healing", "max_self_healing"),
    ("damage_mitigated", "max_damage_mitigated"),
    ("damage_absorbed", "max_absorption_provided"),
    ("heal_prevented", "max_heal_prevented"),
    ("creep_kills", "max_creep_kills"),
    ("neutral_kills", "max_neutral_kills"),
    ("possible_creeps", "max_possible_creeps"),
    ("max_health", "max_max_health"),
    ("weapon_power", "max_weapon_power"),
    ("tech_power", "max_tech_power"),
];

/// The Nullable columns averaged over their non-NULL rows: the response fields
/// `avg_{column}`, which follow [`AVERAGES`] in this order. The rollup keeps their sums as
/// `sum_*` and their non-NULL counts as `n_*`.
const NULLABLE_AVERAGES: [&str; 2] = ["first_mid_boss_time_s", "first_objective_destroyed_time_s"];

/// `preferred_block_size_bytes = 0`: the ~50 numeric columns make rows ~240 bytes wide, so the
/// default 1 MB block budget shrinks every read to one granule and multiplies the per-read
/// overhead. Full 65,536-row blocks cut wall time by 16% at +25% peak memory (~750 MB).
fn build_query(query: &GameStatsQuery) -> String {
    let info_filters = query.match_info().build();
    let player_filter_inputs = PlayerFilters {
        account_ids: query.account_ids.as_deref(),
        hero_ids: query.hero_ids.as_deref(),
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        include_item_ids: query.include_item_ids.as_deref(),
        exclude_item_ids: query.exclude_item_ids.as_deref(),
        ability_order_prefix: query.ability_order_prefix.as_deref(),
        ability_unlock_order_prefix: query.ability_unlock_order_prefix.as_deref(),
        ..Default::default()
    };
    let mut player_filters = player_filter_inputs.build();
    // Account reads look the account's matches up on `player_match_stats` first, so the
    // `match_id` key prunes the read instead of the account bloom filters checking every granule
    // of the window: identical results, -51% CPU.
    player_filters.extend(account_match_prefilter(
        player_filter_inputs,
        &MatchScope::new(
            query.match_mode.as_deref(),
            query.game_mode.as_deref(),
            query.match_info(),
        ),
    ));
    let player_filters = join_filters(&player_filters);
    let bucket = query.bucket.base_expr();
    let game_mode_filter = GameMode::sql_filter(query.game_mode.as_deref());
    let match_mode_filter = MatchMode::sql_filter(query.match_mode.as_deref());
    let averages =
        AVERAGES
            .iter()
            .map(|(name, expr)| format!("avg({expr}) AS avg_{name},\n        "))
            .chain(NULLABLE_AVERAGES.iter().map(|col| {
                format!("assumeNotNull(coalesce(avg({col}), 0)) AS avg_{col},\n        ")
            }))
            .collect::<Vec<_>>()
            .concat();
    format!(
        "
    SELECT
        {bucket} AS bucket,
        uniq(match_id) AS total_matches,
        uniq(account_id) AS total_players,
        {averages}uniqIf(match_id, length(`mid_boss.destroyed_time_s`) > 0) / greatest(1, uniq(match_id)) AS mid_boss_kill_rate,
        avg(abandon_match_time_s > 0) AS abandon_rate,
        uniqIf(match_id, winning_team = 'Team0') AS team0_wins,
        uniqIf(match_id, winning_team = 'Team1') AS team1_wins,
        avg(permanent_buffs) AS avg_permanent_buffs,
        avg(permanent_buffs * 60 / greatest(1, duration_s)) AS avg_permanent_buffs_per_min,
        avg(first_permanent_buff_time_s) AS avg_first_permanent_buff_time_s
    FROM {SOULS_VIEW}
    WHERE {match_mode_filter}
        AND {game_mode_filter}
        {info_filters}
        {player_filters}
    GROUP BY bucket
    ORDER BY bucket
    SETTINGS log_comment = 'game_stats', apply_patch_parts = 0, preferred_block_size_bytes = 0
    "
    )
}

/// The game-stats rollup, rebuilt per day by `services/cohort_agg_refresh.rs` from
/// [`agg_select_body`]. Its columns are [`AGG_GRAIN`], then [`agg_measures`], then
/// `built_through`.
pub(crate) const AGG_TABLE: &str = "default.game_stats_agg";
pub(crate) const AGG_STAGING: &str = "default.game_stats_agg_staging";
/// Days the refresh job checks for new matches every run. It keeps every day of the data, not
/// just these: the rest it rebuilds once their build is a week old (see
/// `cohort_agg_refresh::History`), so all-time windows are served too.
pub(crate) const AGG_HORIZON_DAYS: u32 = 120;
/// The first day the rollup keeps. Reads prune the base-table scans for matches ingested after
/// a build only while the built days form one run (see `rollup_window::BuiltDays`), and the data
/// has no matches from 2024-04-30 to 2024-05-17, so the few matches before are read from
/// `match_player`.
pub(crate) const AGG_FIRST_DAY: &str = "2024-05-18";

/// Every column of the grain is match-level, so each match falls into exactly one row and the
/// match counts (`n_matches`, the wins, `n_mid_boss_matches`) add up exactly across rows.
const AGG_GRAIN: &[(&str, &str)] = &[
    ("game_mode", "game_mode"),
    ("match_mode", "match_mode"),
    ("least_badge", "ifNull(average_badge, 0)"),
    ("greatest_badge", "ifNull(average_badge, 65535)"),
    ("day", "toDate(start_time)"),
];

/// The rollup's measures, `(column, aggregate over match_player rows)`, in table order.
/// `players_state` is a `uniqCombined(14)` state like the item rollups'. On a 30-day window,
/// `total_players` is off by ~0.5% overall and up to ~3% in single badge buckets, where the base
/// query's `uniq` is exact (under 65,536 players). Plain `uniq` states would match it, but cost
/// 3.5-5x the merge CPU (7.4 vs 1.4 CPU-s all-time) and 5x the storage.
fn agg_measures() -> &'static [(String, String)] {
    static MEASURES: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
        let mut measures = vec![
            ("n_rows", "count()".to_owned()),
            ("n_matches", "uniqExact(match_id)".to_owned()),
            (
                "n_mid_boss_matches",
                "uniqExactIf(match_id, length(`mid_boss.destroyed_time_s`) > 0)".to_owned(),
            ),
            (
                "n_team0_wins",
                "uniqExactIf(match_id, winning_team = 'Team0')".to_owned(),
            ),
            (
                "n_team1_wins",
                "uniqExactIf(match_id, winning_team = 'Team1')".to_owned(),
            ),
            (
                "players_state",
                "uniqCombinedState(14)(account_id)".to_owned(),
            ),
            ("n_abandons", "countIf(abandon_match_time_s > 0)".to_owned()),
        ]
        .into_iter()
        .map(|(col, expr)| (col.to_owned(), expr))
        .collect::<Vec<_>>();
        measures.extend(
            AVERAGES
                .iter()
                .map(|(name, expr)| (format!("sum_{name}"), format!("sum({expr})"))),
        );
        for col in NULLABLE_AVERAGES
            .iter()
            .chain(&["first_permanent_buff_time_s"])
        {
            measures.push((format!("sum_{col}"), format!("sum(ifNull({col}, 0))")));
            measures.push((format!("n_{col}"), format!("count({col})")));
        }
        measures.push((
            "sum_permanent_buffs".to_owned(),
            "sum(permanent_buffs)".to_owned(),
        ));
        measures.push((
            "sum_permanent_buffs_per_min".to_owned(),
            "sum(permanent_buffs * 60 / greatest(1, duration_s))".to_owned(),
        ));
        measures
    });
    &MEASURES
}

fn game_stats_agg() -> Rollup<'static> {
    static COLUMNS: LazyLock<String> = LazyLock::new(|| {
        agg_measures()
            .iter()
            .map(|(col, _)| col.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    });
    Rollup {
        table: AGG_TABLE,
        grain: AGG_GRAIN,
        measures: &COLUMNS,
        // The table keeps every day; the horizon only matters for `Reach::Days`, which no
        // game-stats request uses.
        coverage: Coverage::Incremental {
            horizon_days: u32::MAX,
        },
    }
}

/// The `game_stats_agg` rows of the matches `where_clause` selects, grouped by the grain columns
/// of `grain_select`/`group_by`: a window's partial days, or a whole rollup day.
fn agg_rows(
    EdgeRows {
        where_clause,
        grain_select,
        group_by,
    }: &EdgeRows,
) -> String {
    let measures = agg_measures()
        .iter()
        .map(|(col, expr)| format!("{expr} AS {col}"))
        .collect::<Vec<_>>()
        .join(",\n    ");
    // A request filtering and bucketing on no grain column needs one row of totals.
    let group_by = if group_by.is_empty() {
        String::new()
    } else {
        format!("\nGROUP BY {group_by}")
    };
    format!(
        "SELECT
    {grain_select}{measures}
FROM {SOULS_VIEW}
WHERE match_mode IN ('Ranked', 'Unranked') AND account_id != 0 AND {where_clause}{group_by}"
    )
}

/// The `game_stats_agg` rows of the matches selected by `since_clause`, at the full grain and
/// in the table's column order. The refresh job builds the rollup's days with it.
pub(crate) fn agg_select_body(since_clause: &str) -> String {
    agg_rows(&EdgeRows {
        where_clause: since_clause.to_owned(),
        grain_select: AGG_GRAIN
            .iter()
            .map(|(col, expr)| format!("{expr} AS {col},\n    "))
            .collect::<Vec<_>>()
            .concat(),
        group_by: AGG_GRAIN
            .iter()
            .map(|(col, _)| *col)
            .collect::<Vec<_>>()
            .join(", "),
    })
}

/// Builds a query against `game_stats_agg` when the request falls within the subset its grain
/// covers, else `None` (the caller then uses the base-table query). The grain serves game mode,
/// match mode, badge and time-range filters and the non-hourly buckets; per-player filters
/// (account, hero, net worth, items, ability order), duration, match id and hourly buckets need
/// the base table. Only the window's whole days come from the rollup, its partial days and the
/// matches ingested since a day was built from `match_player` (see
/// [`rollup_window`](super::rollup_window)). A window without a whole day uses the base table.
/// It reads `players_state`, so the columns cache stays off ([`ROLLUP_STATE_SETTINGS`]).
fn build_mv_query(query: &GameStatsQuery) -> Option<String> {
    let bucket_expr = query.bucket.mv_bucket_expr()?;
    let personalized = is_non_empty(query.account_ids.as_deref())
        || is_non_empty(query.hero_ids.as_deref())
        || is_non_empty(query.include_item_ids.as_deref())
        || is_non_empty(query.exclude_item_ids.as_deref())
        || is_non_empty(query.ability_order_prefix.as_deref())
        || is_non_empty(query.ability_unlock_order_prefix.as_deref());
    let unsupported_filter = query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some()
        || !MatchMode::is_agg_servable(query.match_mode.as_deref());
    if personalized || unsupported_filter {
        return None;
    }
    let split = DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp)?;
    let filters = RollupFilters::new(
        query.game_mode.as_deref(),
        query.match_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    );
    let source = game_stats_agg().source(&split, &filters, bucket_expr, agg_rows);
    let averages = AVERAGES
        .iter()
        .map(|(name, _)| format!("sum(sum_{name}) / sum(n_rows) AS avg_{name},\n        "))
        .chain(NULLABLE_AVERAGES.iter().map(|col| {
            format!(
                "if(sum(n_{col}) = 0, 0, sum(sum_{col}) / sum(n_{col})) AS avg_{col},\n        "
            )
        }))
        .collect::<Vec<_>>()
        .concat();
    Some(format!(
        "
    SELECT
        {bucket_expr} AS bucket,
        sum(n_matches) AS total_matches,
        uniqCombinedMerge(14)(players_state) AS total_players,
        {averages}sum(n_mid_boss_matches) / greatest(1, sum(n_matches)) AS mid_boss_kill_rate,
        sum(n_abandons) / sum(n_rows) AS abandon_rate,
        sum(n_team0_wins) AS team0_wins,
        sum(n_team1_wins) AS team1_wins,
        sum(sum_permanent_buffs) / sum(n_rows) AS avg_permanent_buffs,
        sum(sum_permanent_buffs_per_min) / sum(n_rows) AS avg_permanent_buffs_per_min,
        if(sum(n_first_permanent_buff_time_s) = 0, NULL, sum(sum_first_permanent_buff_time_s) / sum(n_first_permanent_buff_time_s)) AS avg_first_permanent_buff_time_s
    FROM {source}
    GROUP BY bucket
    HAVING sum(n_rows) > 0
    ORDER BY bucket
    SETTINGS log_comment = 'game_stats_mv', apply_patch_parts = 0, preferred_block_size_bytes = 0{ROLLUP_STATE_SETTINGS}
    "
    ))
}

cached_ch_query! {
    fn run_query(3600) -> Vec<AnalyticsGameStats>;
}

async fn get_game_stats(
    ch_client: &clickhouse::Client,
    mut query: GameStatsQuery,
) -> APIResult<Arc<Vec<AnalyticsGameStats>>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    let query_str = build_mv_query(&query).unwrap_or_else(|| build_query(&query));
    debug!(?query_str);
    Ok(run_query(ch_client, &query_str).await?)
}

#[utoipa::path(
    get,
    path = "/game-stats",
    params(GameStatsQuery),
    responses(
        (status = OK, description = "Game Stats", body = [AnalyticsGameStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch game stats")
    ),
    tags = ["Analytics"],
    summary = "Game Stats",
    description = super::describe("
Retrieves aggregate game-level statistics.

    ")
)]
pub(crate) async fn game_stats(
    Query(mut query): Query<GameStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    filter_protected_accounts(&state, &mut query.account_ids, None).await?;

    get_game_stats(&state.ch_client_ro, query).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::proptest_utils::{assert_parses, assert_valid_sql};

    #[test]
    fn account_reads_go_through_the_player_match_stats_prefilter() {
        let sql = build_query(&GameStatsQuery {
            account_ids: Some(vec![42]),
            ..Default::default()
        });
        assert!(sql.contains("account_id IN (42)"));
        assert!(sql.contains("match_id IN (SELECT match_id FROM player_match_stats WHERE"));
        assert!(!build_query(&GameStatsQuery::default()).contains("player_match_stats"));
    }

    #[test]
    fn hero_bucket_groups_the_base_query_by_hero() {
        let query = GameStatsQuery {
            bucket: GameStatsBucket::Hero,
            min_unix_timestamp: Some(1_790_121_600),
            ..Default::default()
        };
        assert!(build_mv_query(&query).is_none());
        let sql = build_query(&query);
        assert!(sql.contains("toUInt32(hero_id) AS bucket"));
        assert!(sql.contains("GROUP BY bucket"));
        assert_eq!(
            serde_json::from_str::<GameStatsBucket>("\"hero\"").unwrap(),
            GameStatsBucket::Hero
        );
        // The match-level buckets keep their SQL, so their cache keys don't change.
        for (bucket, match_bucket) in [
            (GameStatsBucket::NoBucket, BucketQuery::NoBucket),
            (GameStatsBucket::AvgBadge, BucketQuery::AvgBadge),
            (GameStatsBucket::StartTimeHour, BucketQuery::StartTimeHour),
            (GameStatsBucket::StartTimeDay, BucketQuery::StartTimeDay),
            (GameStatsBucket::StartTimeWeek, BucketQuery::StartTimeWeek),
            (GameStatsBucket::StartTimeMonth, BucketQuery::StartTimeMonth),
        ] {
            assert_eq!(bucket.base_expr(), match_bucket.base_expr());
            assert_eq!(bucket.mv_bucket_expr(), match_bucket.mv_bucket_expr());
            assert_eq!(bucket.to_string(), match_bucket.to_string());
        }
    }

    #[test]
    fn duration_bucket_groups_the_base_query_by_5_minute_steps() {
        let query = GameStatsQuery {
            bucket: GameStatsBucket::Duration,
            min_unix_timestamp: Some(1_790_121_600),
            ..Default::default()
        };
        // The rollup has no duration column.
        assert!(build_mv_query(&query).is_none());
        let sql = build_query(&query);
        assert_valid_sql(&sql);
        assert!(sql.contains("toUInt32(intDiv(duration_s, 300) * 300) AS bucket"));
        assert!(sql.contains("GROUP BY bucket"));
        assert_eq!(
            serde_json::from_str::<GameStatsBucket>("\"duration\"").unwrap(),
            GameStatsBucket::Duration
        );
    }

    #[test]
    fn buff_averages_read_the_scalar_columns() {
        let sql = build_query(&GameStatsQuery {
            min_unix_timestamp: Some(1_790_121_600),
            ..Default::default()
        });
        assert!(sql.contains("avg(permanent_buffs) AS avg_permanent_buffs"));
        assert!(
            sql.contains("avg(first_permanent_buff_time_s) AS avg_first_permanent_buff_time_s")
        );
        assert!(!sql.contains("power_up_buffs"));
    }

    /// The `AS` aliases of the outer `SELECT`, in order.
    fn output_columns(sql: &str) -> Vec<String> {
        let select = sql.split("\n    FROM ").next().expect("a FROM");
        select
            .lines()
            .filter_map(|line| line.trim().trim_end_matches(',').rsplit_once(" AS "))
            .map(|(_, alias)| alias.to_owned())
            .collect()
    }

    #[test]
    fn rollup_selects_the_columns_of_the_base_query() {
        for bucket in [
            GameStatsBucket::NoBucket,
            GameStatsBucket::AvgBadge,
            GameStatsBucket::StartTimeDay,
            GameStatsBucket::StartTimeWeek,
            GameStatsBucket::StartTimeMonth,
        ] {
            let query = GameStatsQuery {
                bucket,
                min_unix_timestamp: Some(1_790_121_600),
                min_average_badge: Some(50),
                game_mode: Some(vec![GameMode::Normal]),
                ..Default::default()
            };
            let mv = build_mv_query(&query).expect("routes to the rollup");
            assert_valid_sql(&mv);
            assert!(mv.contains("FROM default.game_stats_agg"));
            // It reads `players_state`, which the columns cache leaks.
            assert!(mv.contains("use_columns_cache = 0"));
            let columns = output_columns(&mv);
            assert_eq!(columns, output_columns(&build_query(&query)));
            // Every field of `AnalyticsGameStats`.
            assert_eq!(columns.len(), 61);
        }
    }

    #[test]
    fn rollup_skips_requests_its_grain_cannot_serve() {
        let base = GameStatsQuery {
            min_unix_timestamp: Some(1_790_121_600),
            ..Default::default()
        };
        assert!(build_mv_query(&base).is_some());
        for query in [
            GameStatsQuery {
                bucket: GameStatsBucket::StartTimeHour,
                ..base.clone()
            },
            GameStatsQuery {
                bucket: GameStatsBucket::Hero,
                ..base.clone()
            },
            GameStatsQuery {
                bucket: GameStatsBucket::Duration,
                ..base.clone()
            },
            GameStatsQuery {
                hero_ids: Some(vec![1]),
                ..base.clone()
            },
            GameStatsQuery {
                account_ids: Some(vec![1]),
                ..base.clone()
            },
            GameStatsQuery {
                min_networth: Some(1),
                ..base.clone()
            },
            GameStatsQuery {
                max_duration_s: Some(1800),
                ..base.clone()
            },
            GameStatsQuery {
                min_match_id: Some(1),
                ..base.clone()
            },
            GameStatsQuery {
                include_item_ids: Some(vec![1]),
                ..base.clone()
            },
            GameStatsQuery {
                ability_order_prefix: Some(vec![1]),
                ..base.clone()
            },
            GameStatsQuery {
                match_mode: Some(vec![MatchMode::PrivateLobby]),
                ..base.clone()
            },
            // No whole day.
            GameStatsQuery {
                min_unix_timestamp: Some(1_790_121_600 + 3600),
                max_unix_timestamp: Some(1_790_121_600 + 7200),
                ..base
            },
        ] {
            assert!(build_mv_query(&query).is_none(), "{query:?}");
        }
    }

    #[test]
    fn rollup_reads_partial_days_from_match_player() {
        // 2026-10-05 14:00 to 2026-10-08 14:00 UTC.
        let sql = build_mv_query(&GameStatsQuery {
            min_unix_timestamp: Some(1_791_208_800),
            max_unix_timestamp: Some(1_791_468_000),
            ..Default::default()
        })
        .expect("routes to the rollup");
        assert!(sql.contains("day >= toDate(1791244800) AND day < toDate(1791417600)"));
        assert!(sql.contains(
            "((start_time >= 1791208800 AND start_time <= 1791244799) OR \
             (start_time >= 1791417600 AND start_time <= 1791468000)"
        ));
        // Neither the bucket nor a filter needs a grain column: one row of totals per scan.
        let sql = build_mv_query(&GameStatsQuery {
            min_unix_timestamp: Some(1_791_208_800),
            game_mode: None,
            ..Default::default()
        })
        .expect("routes to the rollup");
        assert_valid_sql(&sql);
        assert!(!sql.contains("GROUP BY \n"));
        assert!(sql.contains("HAVING sum(n_rows) > 0"));
    }

    #[test]
    fn rollup_rows_have_the_table_column_order() {
        let body = agg_select_body("TRUE");
        assert_parses(&body);
        let columns = body
            .lines()
            .filter_map(|line| line.trim().trim_end_matches(',').rsplit_once(" AS "))
            .map(|(_, col)| col)
            .collect::<Vec<_>>();
        let expected = AGG_GRAIN
            .iter()
            .map(|(col, _)| *col)
            .chain(agg_measures().iter().map(|(col, _)| col.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(columns, expected);
        assert_eq!(
            game_stats_agg().measures.split(", ").count(),
            agg_measures().len()
        );
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn game_stats_build_query_is_valid_sql(query: GameStatsQuery) {
            // The generated SELECT has ~44 deeply-nested expressions which can
            // exhaust the default test thread's 2 MiB stack inside the parser.
            // Validate on a thread with a larger stack instead.
            let sql = build_query(&query);
            let mv = build_mv_query(&query);
            match std::thread::Builder::new()
                .stack_size(16 * 1024 * 1024)
                .spawn(move || {
                    assert_valid_sql(&sql);
                    if let Some(mv) = mv {
                        assert_valid_sql(&mv);
                    }
                })
            {
                Ok(handle) => {
                    if let Err(panic) = handle.join() {
                        std::panic::resume_unwind(panic);
                    }
                }
                Err(err) => panic!("failed to spawn validator thread: {err}"),
            }
        }
    }
}
