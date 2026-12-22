use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use cached::macros::cached;
use clickhouse::Row;
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use tracing::debug;
use utoipa::{IntoParams, ToSchema};

use super::common_filters::{
    BucketQuery as CommonBucket, MatchScope, PlayerFilters, SOULS_VIEW, account_match_prefilter,
    filter_protected_accounts, id_list, join_filters, round_timestamps,
};
use super::player_performance_curve_agg;
use super::power_up_buffs::{PERMANENT_BUFF_TIMES, PERMANENT_BUFFS_AT_TICKS};
use crate::context::AppState;
use crate::error::APIResult;
use crate::services::ch_cost::TrackedQuery as _;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{comma_separated_deserialize_option, default_last_month_timestamp};
use crate::utils::sql::{cached_ch_query, impl_match_info};

fn default_resolution() -> Option<u8> {
    10.into()
}

/// How to split the curve.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
pub(crate) enum BucketQuery {
    /// No Bucketing: one curve.
    #[default]
    NoBucket,
    /// Bucket By Average Badge Level (tier = first digits, subtier = last digit) of both teams
    /// involved, 0 when unknown: one curve per badge, each point with the badge in `bucket`. See
    /// more: <https://api.deadlock-api.com/v1/assets/ranks>
    AvgBadge,
}

impl BucketQuery {
    /// The bucket expression against `match_player`, `None` without bucketing.
    pub(super) const fn base_expr(self) -> Option<&'static str> {
        match self {
            Self::NoBucket => None,
            Self::AvgBadge => Some(CommonBucket::AvgBadge.base_expr()),
        }
    }

    /// The bucket expression against the curve rollups (`least_badge`/`greatest_badge`),
    /// `None` without bucketing.
    pub(super) const fn agg_expr(self) -> Option<&'static str> {
        match self {
            Self::NoBucket => None,
            Self::AvgBadge => CommonBucket::AvgBadge.mv_bucket_expr(),
        }
    }
}

/// Per-tick soul sources as (response name, `match_player` column), averaged per time bucket.
/// Sources without a flat `stats.gold_*` column read their `stats.gold_source_*_gold` column.
/// Order must match the `gold_*_avg`/`gold_*_std` field order in [`PlayerPerformanceCurvePoint`].
const GOLD_SOURCES: [(&str, &str); 22] = [
    ("gold_player", "stats.gold_player"),
    ("gold_player_orbs", "stats.gold_player_orbs"),
    ("gold_lane_creep", "stats.gold_lane_creep"),
    ("gold_lane_creep_orbs", "stats.gold_lane_creep_orbs"),
    ("gold_neutral_creep", "stats.gold_neutral_creep"),
    ("gold_neutral_creep_orbs", "stats.gold_neutral_creep_orbs"),
    ("gold_boss", "stats.gold_boss"),
    ("gold_boss_orb", "stats.gold_boss_orb"),
    ("gold_treasure", "stats.gold_treasure"),
    ("gold_denied", "stats.gold_denied"),
    ("gold_death_loss", "stats.gold_death_loss"),
    ("gold_assists", "stats.gold_source_assists_gold"),
    ("gold_team_bonus", "stats.gold_source_team_bonus_gold"),
    ("gold_breakable", "stats.gold_source_breakable_gold"),
    (
        "gold_ability_assassinate",
        "stats.gold_source_ability_assassinate_gold",
    ),
    (
        "gold_item_trophy_collector",
        "stats.gold_source_item_trophy_collector_gold",
    ),
    (
        "gold_item_cultist_sacrifice",
        "stats.gold_source_item_cultist_sacrifice_gold",
    ),
    (
        "gold_item_goose_egg",
        "stats.gold_source_item_goose_egg_gold",
    ),
    (
        "gold_item_scrooges_ledger",
        "stats.gold_source_item_scrooges_ledger_gold",
    ),
    (
        "gold_item_charity_kettle",
        "stats.gold_source_item_charity_kettle_gold",
    ),
    (
        "gold_item_six_geese_a_laying",
        "stats.gold_source_item_six_geese_a_laying_gold",
    ),
    (
        "gold_item_naughty_list",
        "stats.gold_source_item_naughty_list_gold",
    ),
];

/// Per-tick cumulative damage dealt per target as (response name, `match_player` column),
/// averaged per time bucket. Order must match the `*_damage_avg`/`*_damage_std` field order in
/// [`PlayerPerformanceCurvePoint`].
const DAMAGE_SOURCES: [(&str, &str); 4] = [
    ("player_damage", "stats.player_damage"),
    ("boss_damage", "stats.boss_damage"),
    ("neutral_damage", "stats.neutral_damage"),
    ("creep_damage", "stats.creep_damage"),
];

/// Per-tick cumulative kills per target (besides hero kills, see `kills_avg`) as (response
/// name, `match_player` column), averaged per time bucket. Order must match the
/// `*_kills_avg`/`*_kills_std` field order in [`PlayerPerformanceCurvePoint`].
const KILL_SOURCES: [(&str, &str); 4] = [
    ("boss_kills", "stats.gold_source_bosses_kills"),
    ("neutral_kills", "stats.neutral_kills"),
    ("creep_kills", "stats.creep_kills"),
    ("denies", "stats.denies"),
];

/// Per-tick cumulative healing, barriers and self-inflicted damage as (response name,
/// `match_player` column), averaged per time bucket. Order must match the `*_avg`/`*_std` field
/// order in [`PlayerPerformanceCurvePoint`].
const HEALTH_SOURCES: [(&str, &str); 3] = [
    ("player_healing", "stats.player_healing"),
    ("player_barriering", "stats.player_barriering"),
    ("self_damage", "stats.self_damage"),
];

/// Every metric of a curve point as (response name, `match_player` column), in field order.
pub(super) fn curve_metrics() -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        ("net_worth", "stats.net_worth"),
        ("kills", "stats.kills"),
        ("deaths", "stats.deaths"),
        ("assists", "stats.assists"),
    ]
    .into_iter()
    .chain(GOLD_SOURCES)
    .chain(DAMAGE_SOURCES)
    .chain(KILL_SOURCES)
    .chain(HEALTH_SOURCES)
}

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(crate) struct PlayerPerformanceCurveQuery {
    /// Split the curve by a field. With `avg_badge` the response holds one curve per average
    /// badge, each point with the badge in `bucket`, ordered by badge and then `game_time`.
    #[serde(default)]
    #[param(inline)]
    pub(super) bucket: BucketQuery,
    /// Resolution for relative game times in percent (0-100).
    /// **Default:** 10 (buckets of 10%).
    /// Set to **0** to use absolute game time (seconds).
    #[param(minimum = 0, maximum = 100, default = 10)]
    #[serde(default = "default_resolution")]
    pub(super) resolution: Option<u8>,
    /// Comma-separated game modes. Valid values: `normal`, `street_brawl`. **Default:** `normal`.
    #[serde(
        default = "GameMode::default_list",
        deserialize_with = "GameMode::deserialize_list"
    )]
    #[param(value_type = Option<String>, default = "normal")]
    pub(super) game_mode: Option<Vec<GameMode>>,
    /// Filter matches based on the match mode. Valid values: `unranked`, `private_lobby`, `coop_bot`, `ranked`, `server_test`, `tutorial`, `hero_labs`. **Default:** `ranked,unranked`.
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(
            strategy = "proptest::option::of(proptest::collection::vec(proptest::prelude::any::<crate::utils::match_modes::MatchMode>(), 0..=4))"
        )
    )]
    pub(super) match_mode: Option<Vec<MatchMode>>,
    /// Filter matches based on their start time (Unix timestamp). **Default:** 30 days ago.
    #[serde(default = "default_last_month_timestamp")]
    #[param(default = default_last_month_timestamp)]
    pub(super) min_unix_timestamp: Option<i64>,
    /// Filter matches based on their start time (Unix timestamp).
    pub(super) max_unix_timestamp: Option<i64>,
    /// Filter matches based on their duration in seconds (up to 7000s).
    #[param(maximum = 7000)]
    pub(super) min_duration_s: Option<u64>,
    /// Filter matches based on their duration in seconds (up to 7000s).
    #[param(maximum = 7000)]
    pub(super) max_duration_s: Option<u64>,
    /// Filter players based on their final net worth.
    pub(super) min_networth: Option<u64>,
    /// Filter players based on their final net worth.
    pub(super) max_networth: Option<u64>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of *both* teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[param(minimum = 0, maximum = 116)]
    pub(super) min_average_badge: Option<u8>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of *both* teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[param(minimum = 0, maximum = 116)]
    pub(super) max_average_badge: Option<u8>,
    /// Filter matches based on their ID.
    pub(super) min_match_id: Option<u64>,
    /// Filter matches based on their ID.
    pub(super) max_match_id: Option<u64>,
    /// Filter matches based on the hero IDs. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    pub(super) hero_ids: Option<Vec<u32>>,
    /// Only players who started the match with this hero build selected. Matches without a processed demo record no
    /// build. See more: <https://api.deadlock-api.com/v1/analytics/hero-build-stats/{hero_id}>
    pub(super) hero_build_id: Option<u64>,
    /// Comma separated list of item ids to include (only players who have purchased these items). See more: <https://api.deadlock-api.com/v1/assets/items>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    pub(super) include_item_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to exclude (only players who have not purchased these items). See more: <https://api.deadlock-api.com/v1/assets/items>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    pub(super) exclude_item_ids: Option<Vec<u32>>,
    /// Comma separated list of ability ids: only players whose ability upgrade order starts with exactly this sequence (one entry per ability point spent, unlocks included; see `ability_unlock_order_prefix` to match only the unlock order). See more: <https://api.deadlock-api.com/v1/analytics/ability-order-stats>
    // Order matters, and repeated keys reach the API reordered: clients must send one `a,b` value.
    #[param(explode = false)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    pub(super) ability_order_prefix: Option<Vec<u32>>,
    /// Comma separated list of ability ids: only players who unlocked (put their first point into) their abilities in exactly this order, e.g. `a,b` for players who unlocked `a` first and `b` second. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    // Order matters, and repeated keys reach the API reordered: clients must send one `a,b` value.
    #[param(explode = false)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    pub(super) ability_unlock_order_prefix: Option<Vec<u32>>,
    /// Comma separated list of account ids to include
    #[param(inline, min_items = 1, max_items = 1_000)]
    #[serde(default, deserialize_with = "steam_id::de::account_ids_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    pub(super) account_ids: Option<Vec<u32>>,
}

impl_match_info!(PlayerPerformanceCurveQuery);

/// Declares the response point [`PlayerPerformanceCurvePoint`] and the `ClickHouse` rows it is
/// built from: [`CurveRow`] of an unbucketed query and [`CurveBucketRow`] of a bucketed one,
/// which selects `bucket` before the point's columns. The rows have no `bucket` field or the
/// bucket first, so an unbucketed query's SQL stays as it was before bucketing existed.
macro_rules! curve_point {
    (
        pub struct $name:ident {
            $($(#[$meta:meta])* pub $field:ident: $ty:ty,)*
        }
    ) => {
        #[derive(Debug, Clone, Serialize, ToSchema)]
        pub struct $name {
            $($(#[$meta])* pub $field: $ty,)*
            /// The point's bucket with `bucket` set: the average badge for `bucket=avg_badge`.
            /// Absent without bucketing.
            #[serde(skip_serializing_if = "Option::is_none")]
            pub bucket: Option<u32>,
        }

        /// A point of an unbucketed curve query.
        #[derive(Debug, Clone, Row, Serialize, Deserialize)]
        struct CurveRow {
            $($field: $ty,)*
        }

        /// A point of a bucketed curve query, with its bucket.
        #[derive(Debug, Clone, Row, Serialize, Deserialize)]
        struct CurveBucketRow {
            bucket: u32,
            $($field: $ty,)*
        }

        impl CurveRow {
            fn to_point(&self) -> $name {
                $name { $($field: self.$field.clone(),)* bucket: None }
            }
        }

        impl CurveBucketRow {
            fn to_point(&self) -> $name {
                $name { $($field: self.$field.clone(),)* bucket: Some(self.bucket) }
            }
        }
    };
}

curve_point! {
    pub struct PlayerPerformanceCurvePoint {
        /// The time point of the data.
        /// If `resolution` (default 10) is > 0, this is a percentage (0, 10, ..., 100).
        /// If `resolution` is 0, this is the match time in seconds.
        pub game_time: u32,
        /// Average net worth at this time point
        pub net_worth_avg: f64,
        /// Standard deviation of net worth at this time point
        pub net_worth_std: f64,
        /// Average kills at this time point
        pub kills_avg: f64,
        /// Standard deviation of kills at this time point
        pub kills_std: f64,
        /// Average deaths at this time point
        pub deaths_avg: f64,
        /// Standard deviation of deaths at this time point
        pub deaths_std: f64,
        /// Average assists at this time point
        pub assists_avg: f64,
        /// Standard deviation of assists at this time point
        pub assists_std: f64,
        /// Average souls earned from hero kills at this time point, including assist souls
        /// (see `gold_assists_avg`)
        pub gold_player_avg: f64,
        /// Standard deviation of `gold_player_avg` at this time point
        pub gold_player_std: f64,
        /// Average souls earned from secured hero-kill orbs at this time point
        pub gold_player_orbs_avg: f64,
        /// Standard deviation of `gold_player_orbs_avg` at this time point
        pub gold_player_orbs_std: f64,
        /// Average souls earned from lane creeps at this time point
        pub gold_lane_creep_avg: f64,
        /// Standard deviation of `gold_lane_creep_avg` at this time point
        pub gold_lane_creep_std: f64,
        /// Average souls earned from secured lane-creep orbs at this time point
        pub gold_lane_creep_orbs_avg: f64,
        /// Standard deviation of `gold_lane_creep_orbs_avg` at this time point
        pub gold_lane_creep_orbs_std: f64,
        /// Average souls earned from neutral (jungle) creeps at this time point
        pub gold_neutral_creep_avg: f64,
        /// Standard deviation of `gold_neutral_creep_avg` at this time point
        pub gold_neutral_creep_std: f64,
        /// Average souls earned from secured neutral-creep orbs at this time point
        pub gold_neutral_creep_orbs_avg: f64,
        /// Standard deviation of `gold_neutral_creep_orbs_avg` at this time point
        pub gold_neutral_creep_orbs_std: f64,
        /// Average souls earned from objectives at this time point
        pub gold_boss_avg: f64,
        /// Standard deviation of `gold_boss_avg` at this time point
        pub gold_boss_std: f64,
        /// Average souls earned from secured objective orbs at this time point
        pub gold_boss_orb_avg: f64,
        /// Standard deviation of `gold_boss_orb_avg` at this time point
        pub gold_boss_orb_std: f64,
        /// Average souls earned from the urn at this time point
        pub gold_treasure_avg: f64,
        /// Standard deviation of `gold_treasure_avg` at this time point
        pub gold_treasure_std: f64,
        /// Average souls denied to enemies at this time point
        pub gold_denied_avg: f64,
        /// Standard deviation of `gold_denied_avg` at this time point
        pub gold_denied_std: f64,
        /// Average souls lost on death at this time point
        pub gold_death_loss_avg: f64,
        /// Standard deviation of `gold_death_loss_avg` at this time point
        pub gold_death_loss_std: f64,
        /// Average souls earned from assists at this time point (part of `gold_player_avg`)
        pub gold_assists_avg: f64,
        /// Standard deviation of `gold_assists_avg` at this time point
        pub gold_assists_std: f64,
        /// Average souls earned from the team bonus at this time point
        pub gold_team_bonus_avg: f64,
        /// Standard deviation of `gold_team_bonus_avg` at this time point
        pub gold_team_bonus_std: f64,
        /// Average souls earned from breakables (crates, statues) at this time point
        pub gold_breakable_avg: f64,
        /// Standard deviation of `gold_breakable_avg` at this time point
        pub gold_breakable_std: f64,
        /// Average souls earned from the Assassinate ability at this time point
        pub gold_ability_assassinate_avg: f64,
        /// Standard deviation of `gold_ability_assassinate_avg` at this time point
        pub gold_ability_assassinate_std: f64,
        /// Average souls earned from the Trophy Collector item at this time point
        pub gold_item_trophy_collector_avg: f64,
        /// Standard deviation of `gold_item_trophy_collector_avg` at this time point
        pub gold_item_trophy_collector_std: f64,
        /// Average souls earned from the Cultist Sacrifice item at this time point
        pub gold_item_cultist_sacrifice_avg: f64,
        /// Standard deviation of `gold_item_cultist_sacrifice_avg` at this time point
        pub gold_item_cultist_sacrifice_std: f64,
        /// Average souls earned from the Golden Goose Egg item at this time point
        pub gold_item_goose_egg_avg: f64,
        /// Standard deviation of `gold_item_goose_egg_avg` at this time point
        pub gold_item_goose_egg_std: f64,
        /// Average souls earned from the Scrooge's Ledger item at this time point
        pub gold_item_scrooges_ledger_avg: f64,
        /// Standard deviation of `gold_item_scrooges_ledger_avg` at this time point
        pub gold_item_scrooges_ledger_std: f64,
        /// Average souls earned from the Charity Kettle item at this time point
        pub gold_item_charity_kettle_avg: f64,
        /// Standard deviation of `gold_item_charity_kettle_avg` at this time point
        pub gold_item_charity_kettle_std: f64,
        /// Average souls earned from the Six Geese A Laying item at this time point
        pub gold_item_six_geese_a_laying_avg: f64,
        /// Standard deviation of `gold_item_six_geese_a_laying_avg` at this time point
        pub gold_item_six_geese_a_laying_std: f64,
        /// Average souls earned from the Naughty List item at this time point
        pub gold_item_naughty_list_avg: f64,
        /// Standard deviation of `gold_item_naughty_list_avg` at this time point
        pub gold_item_naughty_list_std: f64,
        /// Average damage dealt to enemy heroes at this time point
        pub player_damage_avg: f64,
        /// Standard deviation of `player_damage_avg` at this time point
        pub player_damage_std: f64,
        /// Average damage dealt to objectives at this time point
        pub boss_damage_avg: f64,
        /// Standard deviation of `boss_damage_avg` at this time point
        pub boss_damage_std: f64,
        /// Average damage dealt to neutral (jungle) creeps at this time point
        pub neutral_damage_avg: f64,
        /// Standard deviation of `neutral_damage_avg` at this time point
        pub neutral_damage_std: f64,
        /// Average damage dealt to lane creeps at this time point
        pub creep_damage_avg: f64,
        /// Standard deviation of `creep_damage_avg` at this time point
        pub creep_damage_std: f64,
        /// Average objectives killed (last hits) at this time point
        pub boss_kills_avg: f64,
        /// Standard deviation of `boss_kills_avg` at this time point
        pub boss_kills_std: f64,
        /// Average neutral (jungle) creeps killed at this time point
        pub neutral_kills_avg: f64,
        /// Standard deviation of `neutral_kills_avg` at this time point
        pub neutral_kills_std: f64,
        /// Average lane creeps killed (last hits) at this time point
        pub creep_kills_avg: f64,
        /// Standard deviation of `creep_kills_avg` at this time point
        pub creep_kills_std: f64,
        /// Average lane creeps denied at this time point
        pub denies_avg: f64,
        /// Standard deviation of `denies_avg` at this time point
        pub denies_std: f64,
        /// Average healing done at this time point
        pub player_healing_avg: f64,
        /// Standard deviation of `player_healing_avg` at this time point
        pub player_healing_std: f64,
        /// Average barrier (shield) provided at this time point
        pub player_barriering_avg: f64,
        /// Standard deviation of `player_barriering_avg` at this time point
        pub player_barriering_std: f64,
        /// Average self-inflicted damage at this time point
        pub self_damage_avg: f64,
        /// Standard deviation of `self_damage_avg` at this time point
        pub self_damage_std: f64,
        /// Average permanent buff (power-up) pickups collected up to this time point. Only
        /// matches since build 6712 (2026-09-29) record pickup times, so only players with at
        /// least one timed permanent pickup count; `null` when there are none.
        pub permanent_buffs_avg: Option<f64>,
        /// Standard deviation of `permanent_buffs_avg` at this time point; `null` when there are
        /// no players with timed permanent pickups.
        pub permanent_buffs_std: Option<f64>,
        /// Where in the match the stats snapshots of this point were taken on average, in the
        /// unit of `game_time`. Snapshots are taken every few minutes and at the end of the match,
        /// so with `resolution` > 0 a point holds the snapshots from `game_time` up to the next
        /// point and this is usually about half a bucket later than `game_time`. Percentages are
        /// averaged from whole percents, so they can be off by a few tenths.
        pub game_time_avg: f64,
        /// Number of stats snapshots (one per player per snapshot time) averaged in this point.
        /// Each match has a snapshot at 100%, but only some matches have one in any earlier
        /// bucket, and longer matches more often.
        pub samples: u64,
    }
}

/// Hero-filtered requests read the hero-led `player_performance_curve_by_hero_v3` projection
/// (sorted by `hero_id, game_mode, start_time`) instead of every granule of the base table.
/// Without a hero filter the planner would still pick a hero-led projection and read all of it,
/// so those keep the base table.
fn projection_setting(query: &PlayerPerformanceCurveQuery) -> &'static str {
    if query.hero_ids.as_ref().is_some_and(|h| !h.is_empty()) {
        ""
    } else {
        ", optimize_use_projections = 0"
    }
}

/// The player filters of `build_query`, joined. `match_scope` is the request's match-level filters (modes, time,
/// badge, duration), each true or false for every player of a match alike.
fn player_filters(query: &PlayerPerformanceCurveQuery, match_scope: &str) -> String {
    // With heroes given, a build is filtered through the matches its players had it in rather than on its column: the
    // hero curve projection has no build column, so `hero_build_id = …` reads the base table instead (58M rows and
    // 1.6 s cold for one Haze build over a season, against 0.67 s). A hero is in a match at most once, so the match and
    // the hero name the player. The match lookup takes the request's match filters too, which leave the outer read's
    // rows as they are: without them it reads every match of the hero's build since the start (one build over 35 days
    // at Eternus: 25.8M rows against 5.7M, -22% CPU, same result).
    let hero_ids = query.hero_ids.as_deref().filter(|ids| !ids.is_empty());
    let build_by_match = hero_ids.zip(query.hero_build_id);
    let player_filter_inputs = PlayerFilters {
        hero_ids: query.hero_ids.as_deref(),
        account_ids: query.account_ids.as_deref(),
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        include_item_ids: query.include_item_ids.as_deref(),
        exclude_item_ids: query.exclude_item_ids.as_deref(),
        ability_order_prefix: query.ability_order_prefix.as_deref(),
        ability_unlock_order_prefix: query.ability_unlock_order_prefix.as_deref(),
        hero_build_id: if build_by_match.is_some() {
            None
        } else {
            query.hero_build_id
        },
        ..Default::default()
    };
    let mut player_filters = player_filter_inputs.build();
    // An account filter alone is served by the account bloom filters, which the planner checks
    // over every granule of the window: ~4 s of index analysis per request. The prefilter looks
    // the account's matches up on `player_match_stats`, so the `match_id` key prunes the read
    // and the bloom filters only check the granules left. Measured on production shapes:
    // identical results, -61% CPU, -28% wall.
    player_filters.extend(account_match_prefilter(
        player_filter_inputs,
        &MatchScope::new(
            query.match_mode.as_deref(),
            query.game_mode.as_deref(),
            query.match_info(),
        ),
    ));
    if let Some((hero_ids, hero_build_id)) = build_by_match {
        player_filters.push(format!(
            "match_id IN (SELECT match_id FROM match_player WHERE {match_scope} AND hero_id IN ({}) AND hero_build_id = {hero_build_id})",
            id_list(hero_ids)
        ));
    }
    join_filters(&player_filters)
}

fn build_query(query: &PlayerPerformanceCurveQuery) -> String {
    let info_filters = query.match_info().build();
    let game_mode_filter = GameMode::sql_filter(query.game_mode.as_deref());
    let match_mode_filter = MatchMode::sql_filter(query.match_mode.as_deref());
    let player_filters = player_filters(
        query,
        &format!("{match_mode_filter} AND {game_mode_filter} AND duration_s > 0 {info_filters}"),
    );

    let resolution = query.resolution.unwrap_or(10);
    let (game_time_selection, position, additional_filter) = if resolution == 0 {
        (
            "toUInt32(timestamp_s)".to_owned(),
            "timestamp_s".to_owned(),
            "WHERE (timestamp_s >= 180) AND ((timestamp_s <= 900 AND timestamp_s % 180 = 0) OR (timestamp_s > 900 AND timestamp_s % 300 = 0))",
        )
    } else {
        (
            format!(
                "toUInt32(floor((timestamp_s / duration_s) * (100 / {resolution})) * {resolution})"
            ),
            player_performance_curve_agg::percent_position(
                &player_performance_curve_agg::percent_of_match("timestamp_s"),
            ),
            "",
        )
    };

    let sources = || {
        GOLD_SOURCES
            .into_iter()
            .chain(DAMAGE_SOURCES)
            .chain(KILL_SOURCES)
            .chain(HEALTH_SOURCES)
    };
    let players_sources: String = sources()
        .format_with("", |(s, column), f| {
            f(&format_args!(", {column} as {s}_arr"))
        })
        .to_string();
    let data_sources: String = sources()
        .format_with("", |(s, _), f| f(&format_args!(", {s}_arr as {s}")))
        .to_string();
    let array_join_sources: String = sources()
        .format_with("", |(s, _), f| f(&format_args!(", {s}_arr")))
        .to_string();
    let select_sources: String = sources()
        .format_with("", |(s, _), f| {
            f(&format_args!(
                ",\n        avg({s}) AS {s}_avg,\n        std({s}) AS {s}_std"
            ))
        })
        .to_string();

    // Cumulative permanent buff pickups at each stats tick, counted before the ARRAY JOIN so
    // only one UInt32 per tick is replicated (not the pickup-time array). Rows without pickup
    // timings (pre-6712 matches) are left out of the average via `has_buff_timings`.
    let players_buffs = format!(
        ", {PERMANENT_BUFF_TIMES} AS buff_times, {PERMANENT_BUFFS_AT_TICKS} AS permanent_buffs_arr, \
         notEmpty(buff_times) AS has_buff_timings"
    );
    let projection_setting = projection_setting(query);
    // Without a bucket the SQL stays as it was before bucketing existed: the result cache keys on it.
    let (bucket_column, bucket_passthrough, bucket_key) = query.bucket.base_expr().map_or_else(
        || (String::new(), "", ""),
        |expr| (format!(", {expr} AS bucket"), ", bucket", "bucket, "),
    );
    format!(
        "
    WITH t_players AS (
            SELECT stats.time_stamp_s as timestamp_s, stats.net_worth as net_worths, stats.kills as kills_arr, stats.deaths as deaths_arr, stats.assists as assists_arr{players_sources}{players_buffs}, duration_s{bucket_column}
            FROM {SOULS_VIEW}
            WHERE {match_mode_filter}
                AND {game_mode_filter}
                AND duration_s > 0
                {info_filters}
                {player_filters}
        ),
        t_data AS (
            SELECT timestamp_s, net_worths as net_worth, kills_arr as kills, deaths_arr as deaths, assists_arr as assists{data_sources}, permanent_buffs_arr as permanent_buffs, has_buff_timings, duration_s{bucket_passthrough}
            FROM t_players
            ARRAY JOIN timestamp_s, net_worths, kills_arr, deaths_arr, assists_arr{array_join_sources}, permanent_buffs_arr
        )
    SELECT
        {bucket_key}{game_time_selection} AS game_time,
        avg(net_worth) AS net_worth_avg,
        std(net_worth) AS net_worth_std,
        avg(kills) AS kills_avg,
        std(kills) AS kills_std,
        avg(deaths) AS deaths_avg,
        std(deaths) AS deaths_std,
        avg(assists) AS assists_avg,
        std(assists) AS assists_std{select_sources},
        avgOrNullIf(permanent_buffs, has_buff_timings) AS permanent_buffs_avg,
        stddevPopOrNullIf(permanent_buffs, has_buff_timings) AS permanent_buffs_std,
        avg({position}) AS game_time_avg,
        count() AS samples
    FROM t_data
    {additional_filter}
    GROUP BY {bucket_key}game_time
    ORDER BY {bucket_key}game_time
    SETTINGS log_comment = 'player_performance_curve', apply_patch_parts = 0{projection_setting}
    "
    )
}

/// Whether the agg table `table` holds every day in `[from, to)`. Days are built once and only
/// rebuilt in place, so a positive answer stays true; a negative one is rechecked soon.
#[cached(
    max_size = 1_000,
    ttl_secs = 600,
    convert = "{ (table, days) }",
    key = "(&'static str, (i64, i64))"
)]
async fn agg_days_built(
    ch_client: &clickhouse::Client,
    table: &'static str,
    days: (i64, i64),
) -> clickhouse::error::Result<bool> {
    let (from, to) = days;
    if to <= from {
        return Ok(true);
    }
    let built: u64 = ch_client
        .query(&player_performance_curve_agg::built_days_query(
            table, from, to,
        ))
        .fetch_one_tracked()
        .await?;
    Ok(i64::try_from(built).is_ok_and(|built| built == to.saturating_sub(from) / 86_400))
}

cached_ch_query! {
    fn run_query(3600) -> Vec<CurveRow>;
}

cached_ch_query! {
    fn run_bucket_query(3600) -> Vec<CurveBucketRow>;
}

async fn get_player_performance_curve(
    ch_client: &clickhouse::Client,
    mut query: PlayerPerformanceCurveQuery,
) -> APIResult<Vec<PlayerPerformanceCurvePoint>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    let now = chrono::Utc::now().timestamp();
    let agg_plan = match player_performance_curve_agg::plan(&query, now) {
        Some(plan) if agg_days_built(ch_client, plan.table(), plan.required_days(now)).await? => {
            Some(plan)
        }
        _ => None,
    };
    let query_str = agg_plan.map_or_else(
        || build_query(&query),
        |plan| player_performance_curve_agg::build_agg_query(&query, &plan),
    );
    debug!(?query_str);
    Ok(if query.bucket == BucketQuery::NoBucket {
        run_query(ch_client, &query_str)
            .await?
            .iter()
            .map(CurveRow::to_point)
            .collect()
    } else {
        run_bucket_query(ch_client, &query_str)
            .await?
            .iter()
            .map(CurveBucketRow::to_point)
            .collect()
    })
}

#[utoipa::path(
    get,
    path = "/player-performance-curve",
    params(PlayerPerformanceCurveQuery),
    responses(
        (status = OK, description = "Player Performance Curve", body = [PlayerPerformanceCurvePoint]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch player performance curve")
    ),
    tags = ["Analytics"],
    summary = "Player Performance Curve",
    description = super::describe("
Retrieves player performance statistics (net worth, kills, deaths, assists, souls per source, damage and kills per target, healing, barriers and self damage) over time throughout matches.

With `bucket=avg_badge` the response holds the curve of every average badge from one request, each
point with an extra `bucket` field holding the badge. A curve for a range of badges costs about
as much as all badges at once, so fetch the buckets once instead of one request per badge range.
Wider ranges combine exactly from the buckets' points: with `n = samples`,
`avg = Σ n·avg / Σ n` and `std = sqrt(Σ n·(std² + avg²) / Σ n − avg²)` (`permanent_buffs` only
counts players with pickup timings, so it combines approximately).

Results are cached for **1 hour** based on the unique combination of query parameters provided.

    ")
)]
pub(crate) async fn player_performance_curve(
    Query(mut query): Query<PlayerPerformanceCurveQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    filter_protected_accounts(&state, &mut query.account_ids, None).await?;
    get_player_performance_curve(&state.ch_client_ro, query)
        .await
        .map(Json)
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn player_performance_curve_build_query_is_valid_sql(query: PlayerPerformanceCurveQuery) {
            assert_valid_sql(&build_query(&query));
        }
    }

    #[test]
    fn build_with_heroes_is_filtered_through_its_matches() {
        let with_heroes = PlayerPerformanceCurveQuery {
            hero_ids: Some(vec![8]),
            hero_build_id: Some(696_055),
            ..Default::default()
        };
        let sql = build_query(&with_heroes);
        assert!(sql.contains("AND hero_id IN (8) AND hero_build_id = 696055)"));
        assert_eq!(sql.matches("hero_build_id = 696055").count(), 1);

        // The build's match lookup keeps to the request's matches.
        let scoped = build_query(&PlayerPerformanceCurveQuery {
            min_unix_timestamp: Some(1_793_908_800),
            ..with_heroes
        });
        let lookup = scoped
            .split("match_id IN (SELECT match_id FROM match_player WHERE ")
            .nth(1)
            .and_then(|rest| rest.split(" AND hero_id IN (8)").next())
            .unwrap();
        assert!(lookup.contains("start_time >= 1793908800"));
        assert!(lookup.contains("duration_s > 0"));

        let without_heroes = PlayerPerformanceCurveQuery {
            hero_build_id: Some(696_055),
            ..Default::default()
        };
        assert!(build_query(&without_heroes).contains("hero_build_id = 696055"));
        assert!(!build_query(&without_heroes).contains("match_id IN"));
    }

    #[test]
    fn account_reads_go_through_the_player_match_stats_prefilter() {
        let sql = build_query(&PlayerPerformanceCurveQuery {
            account_ids: Some(vec![42]),
            ..Default::default()
        });
        assert!(sql.contains("account_id IN (42)"));
        assert!(sql.contains("match_id IN (SELECT match_id FROM player_match_stats WHERE"));
        assert!(
            !build_query(&PlayerPerformanceCurveQuery::default()).contains("player_match_stats")
        );
    }

    #[test]
    fn badge_bucket_groups_by_badge_then_game_time() {
        assert!(!build_query(&PlayerPerformanceCurveQuery::default()).contains("bucket"));
        for (resolution, game_time) in [
            (Some(0), "toUInt32(timestamp_s)"),
            (
                None,
                "toUInt32(floor((timestamp_s / duration_s) * (100 / 10)) * 10)",
            ),
        ] {
            let sql = build_query(&PlayerPerformanceCurveQuery {
                bucket: BucketQuery::AvgBadge,
                resolution,
                hero_ids: Some(vec![27]),
                ..Default::default()
            });
            assert_valid_sql(&sql);
            assert!(
                sql.contains(", toUInt32(assumeNotNull(coalesce(average_badge, 0))) AS bucket\n")
            );
            assert!(sql.contains("has_buff_timings, duration_s, bucket\n"));
            assert!(sql.contains(&format!(
                "SELECT\n        bucket, {game_time} AS game_time,"
            )));
            assert!(sql.contains("GROUP BY bucket, game_time\n    ORDER BY bucket, game_time"));
        }
    }

    #[test]
    fn rows_map_to_points_with_a_bucket_only_when_bucketed() {
        assert_eq!(<CurveRow as Row>::COLUMN_NAMES.first(), Some(&"game_time"));
        assert_eq!(
            <CurveBucketRow as Row>::COLUMN_NAMES.first(),
            Some(&"bucket")
        );
        assert_eq!(
            <CurveBucketRow as Row>::COLUMN_NAMES.get(1..),
            Some(<CurveRow as Row>::COLUMN_NAMES)
        );
        let row = |bucket: Option<u32>| {
            serde_json::Value::Object(
                bucket
                    .map(|b| ("bucket".to_owned(), serde_json::json!(b)))
                    .into_iter()
                    .chain(<CurveRow as Row>::COLUMN_NAMES.iter().map(|column| {
                        let value = match *column {
                            "game_time" => serde_json::json!(1200),
                            "samples" => serde_json::json!(3),
                            _ => serde_json::json!(0.0),
                        };
                        ((*column).to_owned(), value)
                    }))
                    .collect(),
            )
        };
        let plain =
            serde_json::to_value(CurveRow::deserialize(row(None)).unwrap().to_point()).unwrap();
        assert!(plain.get("bucket").is_none());
        assert_eq!(plain["game_time"], 1200);
        let bucketed = serde_json::to_value(
            CurveBucketRow::deserialize(row(Some(45)))
                .unwrap()
                .to_point(),
        )
        .unwrap();
        assert_eq!(bucketed["bucket"], 45);
        assert_eq!(bucketed["game_time"], 1200);
    }
}
