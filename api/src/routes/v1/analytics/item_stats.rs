use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use clickhouse_utils::is_query_timeout;
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use strum::Display;
use tracing::{debug, warn};
use utoipa::{IntoParams, ToSchema};

use super::ROLLUP_STATE_SETTINGS;
use super::common_filters::{
    BucketQuery as CommonBucket, CORRUPTED_ITEMS_MIN_MATCH_ID, CORRUPTED_ITEMS_MIN_UNIX_TIMESTAMP,
    ENHANCED_ITEMS_MIN_MATCH_ID, ENHANCED_ITEMS_MIN_UNIX_TIMESTAMP, MatchInfoFilters, MatchScope,
    PlayerFilters, account_match_prefilter, corrupted_sql, default_min_matches_u32, enhanced_sql,
    filter_protected_accounts, is_non_empty, item_first_buy_sql, item_owned_sql, join_filters,
    not_corrupted_sql, not_enhanced_sql, range_filters, round_timestamps, with_legacy_id,
};
use super::item_permutation_stats::UPGRADE_IDS_SQL;
use super::rollup_window::{Coverage, DaySplit, EdgeRows, Reach, Rollup, RollupFilters};
use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::services::ch_admission::ChQueryError;
use crate::services::cohort_agg_refresh::{
    COHORT_PLAYERS_PRECISION, ENEMY_AGG_TABLE, ENEMY_PLAYERS_PRECISION, HORIZON_DAYS,
    ITEM_BUCKET_ROLLUP_MEASURES, ITEM_PLAYERS_PRECISION, ITEM_ROLLUP_MEASURES, cohort_rollup_rows,
    enemy_hero_select_body,
};
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{
    comma_separated_chains_deserialize_option, comma_separated_deserialize_option,
    default_last_month_timestamp,
};
use crate::utils::sql::{
    MAX_FILTERING_AVERAGE_BADGE, MIN_FILTERING_AVERAGE_BADGE, cached_ch_query, having_clause,
    id_list, impl_match_info,
};

/// Maximum number of independent `item_order` chains accepted per request.
const MAX_ITEM_ORDER_CHAINS: usize = 10;
/// Maximum number of item ids in a single `item_order` chain.
const MAX_ITEM_ORDER_LEN: usize = 10;

#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, Display, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum BucketQuery {
    /// No Bucketing
    #[default]
    NoBucket,
    /// Bucket Item Stats By Hero
    Hero,
    /// Bucket Item Stats By Team
    Team,
    /// Bucket Item Stats By Enemy Hero: one row per item and hero on the buyer's opposing team, so
    /// each purchase counts once for every enemy hero. Needs `hero_id`/`hero_ids` or
    /// `account_ids`, unless the only filters are `game_mode`, `match_mode`, the badge range and
    /// the time range.
    EnemyHero,
    /// Bucket Item Stats By Max Average Badge Level (tier = first digits, subtier = last digit) of
    /// both teams involved: one row per item and badge, the same as one request per badge with
    /// `min_average_badge` and `max_average_badge` set to it. Matches without a badge are in bucket
    /// `0`. `min_matches`/`max_matches` apply to each row, and `players` can't be added up over
    /// badges. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    AvgBadge,
    /// Bucket Item Stats By Start Time (Hour)
    StartTimeHour,
    /// Bucket Item Stats By Start Time (Day)
    StartTimeDay,
    /// Bucket Item Stats By Start Time (Week)
    StartTimeWeek,
    /// Bucket Item Stats By Start Time (Month)
    StartTimeMonth,
    /// Bucket Item Stats by Game Time (Minutes)
    GameTimeMin,
    /// Bucket Item Stats by Game Time Normalized with the match duration
    GameTimeNormalizedPercentage,
    /// Bucket Item Stats by Net Worth (grouped by 1000)
    #[serde(rename = "net_worth_by_1000")]
    #[strum(to_string = "net_worth_by_1000")]
    NetWorthBy1000,
    /// Bucket Item Stats by Net Worth (grouped by 2000)
    #[serde(rename = "net_worth_by_2000")]
    #[strum(to_string = "net_worth_by_2000")]
    NetWorthBy2000,
    /// Bucket Item Stats by Net Worth (grouped by 3000)
    #[serde(rename = "net_worth_by_3000")]
    #[strum(to_string = "net_worth_by_3000")]
    NetWorthBy3000,
    /// Bucket Item Stats by Net Worth (grouped by 5000)
    #[serde(rename = "net_worth_by_5000")]
    #[strum(to_string = "net_worth_by_5000")]
    NetWorthBy5000,
    /// Bucket Item Stats by Net Worth (grouped by 10000)
    #[serde(rename = "net_worth_by_10000")]
    #[strum(to_string = "net_worth_by_10000")]
    NetWorthBy10000,
    /// Bucket Item Stats by the buyer's final net worth at the end of the match (grouped by 1000)
    #[serde(rename = "final_net_worth_by_1000")]
    #[strum(to_string = "final_net_worth_by_1000")]
    FinalNetWorthBy1000,
    /// Bucket Item Stats by the buyer's final net worth at the end of the match (grouped by 2000)
    #[serde(rename = "final_net_worth_by_2000")]
    #[strum(to_string = "final_net_worth_by_2000")]
    FinalNetWorthBy2000,
    /// Bucket Item Stats by the buyer's final net worth at the end of the match (grouped by 3000)
    #[serde(rename = "final_net_worth_by_3000")]
    #[strum(to_string = "final_net_worth_by_3000")]
    FinalNetWorthBy3000,
    /// Bucket Item Stats by the buyer's final net worth at the end of the match (grouped by 5000)
    #[serde(rename = "final_net_worth_by_5000")]
    #[strum(to_string = "final_net_worth_by_5000")]
    FinalNetWorthBy5000,
    /// Bucket Item Stats by the buyer's final net worth at the end of the match (grouped by 10000)
    #[serde(rename = "final_net_worth_by_10000")]
    #[strum(to_string = "final_net_worth_by_10000")]
    FinalNetWorthBy10000,
    /// Bucket Item Stats by the hero ability the item was imbued into. The bucket is the ability's
    /// id. Only purchases imbued into an ability are counted, so only items that imbue an ability
    /// (e.g. Mystic Expansion, Compress Cooldown, Duration Extender) appear.
    ImbuedAbility,
}

// Per-purchase net worth at buy time. Precomputed at write time into the
// MATERIALIZED column `items.net_worth_at_buy` and exposed via the ARRAY JOIN
// alias `net_worth_at_buy` (see build_query). This avoids reading the large
// `stats.net_worth`/`stats.time_stamp_s` time-series arrays and the per-purchase
// `arrayFirstIndex` search, which was ~44% of a net-worth-bucket query's cost.
const NET_WORTH_AT_BUY_EXPR: &str = "net_worth_at_buy";

// The same value computed at query time, with the column's MATERIALIZED expression applied
// to the array-joined `buy_time`. The hero-led `item_stats_by_hero_mode_badge_v2` projection
// stores `stats.*` but not `items.net_worth_at_buy`, so referencing the column pushes
// hero-filtered net-worth queries onto a full base-table scan of the window. Measured on
// production shapes: 5.8-11.8 GB read -> 0.18-0.38 GB, 13-45 CPU-s -> 1.3 CPU-s, same rows.
// A purchase before the first snapshot (180 s) takes that snapshot; it used to fall through to
// the player's final net worth (#575, migration 56).
const NET_WORTH_AT_BUY_INLINE_EXPR: &str = "coalesce(arrayElementOrNull(stats.net_worth, arrayFirstIndex(ts -> ts >= buy_time, stats.time_stamp_s) - 1), arrayElementOrNull(stats.net_worth, 1), net_worth)";

/// `expr` floored to a multiple of `step`.
fn net_worth_bucket(expr: &str, step: u32) -> String {
    format!("toUInt32(floor(({expr}) / {step}) * {step})")
}

impl BucketQuery {
    /// `net_worth_expr` is the per-purchase net worth the net-worth buckets floor.
    fn get_select_clause(self, net_worth_expr: &str) -> String {
        match self {
            Self::NoBucket => "toUInt32(0)".to_owned(),
            Self::Hero => "toUInt32(hero_id)".to_owned(),
            Self::Team => "toUInt32(if(team = 'Team0', 0, 1))".to_owned(),
            Self::EnemyHero => "toUInt32(enemy_hero_id)".to_owned(),
            Self::AvgBadge => CommonBucket::AvgBadge.base_expr().to_owned(),
            Self::StartTimeHour => "toStartOfHour(start_time)".to_owned(),
            Self::StartTimeDay => "toStartOfDay(start_time)".to_owned(),
            Self::StartTimeWeek => "toDateTime(toStartOfWeek(start_time))".to_owned(),
            Self::StartTimeMonth => "toDateTime(toStartOfMonth(start_time))".to_owned(),
            Self::GameTimeMin => "toUInt32(floor(buy_time / 60))".to_owned(),
            Self::GameTimeNormalizedPercentage => {
                "toUInt32(floor((buy_time - 1) / duration_s * 100))".to_owned()
            }
            Self::NetWorthBy1000 => net_worth_bucket(net_worth_expr, 1000),
            Self::NetWorthBy2000 => net_worth_bucket(net_worth_expr, 2000),
            Self::NetWorthBy3000 => net_worth_bucket(net_worth_expr, 3000),
            Self::NetWorthBy5000 => net_worth_bucket(net_worth_expr, 5000),
            Self::NetWorthBy10000 => net_worth_bucket(net_worth_expr, 10000),
            Self::FinalNetWorthBy1000 => net_worth_bucket("net_worth", 1000),
            Self::FinalNetWorthBy2000 => net_worth_bucket("net_worth", 2000),
            Self::FinalNetWorthBy3000 => net_worth_bucket("net_worth", 3000),
            Self::FinalNetWorthBy5000 => net_worth_bucket("net_worth", 5000),
            Self::FinalNetWorthBy10000 => net_worth_bucket("net_worth", 10000),
            Self::ImbuedAbility => "toUInt32(imbued_ability_id)".to_owned(),
        }
    }

    /// Whether this bucket's select clause references the net worth at buy time, so the
    /// base query knows to ARRAY JOIN the precomputed `items.net_worth_at_buy` or compute it.
    const fn needs_net_worth_at_buy(self) -> bool {
        matches!(
            self,
            Self::NetWorthBy1000
                | Self::NetWorthBy2000
                | Self::NetWorthBy3000
                | Self::NetWorthBy5000
                | Self::NetWorthBy10000
        )
    }

    /// Bucket expression against the pre-aggregated `item_stats_agg_v3` rollup (or
    /// `item_enemy_stats_agg_v2`, which has its badge and day columns), or
    /// `None` for buckets the view cannot serve. Net-worth and game-time buckets
    /// need per-purchase data (hero-less ones read the [`ItemBucketAgg`] rollups), and
    /// `StartTimeHour` needs sub-day resolution the day-grained view does not keep; those run
    /// against the base table.
    const fn mv_bucket_expr(self) -> Option<&'static str> {
        match self {
            Self::NoBucket => Some("toUInt32(0)"),
            Self::Hero => Some("toUInt32(hero_id)"),
            Self::Team => Some("toUInt32(if(team = 'Team0', 0, 1))"),
            Self::AvgBadge => CommonBucket::AvgBadge.mv_bucket_expr(),
            Self::StartTimeDay => Some("toStartOfDay(toDateTime(day))"),
            Self::StartTimeWeek => Some("toDateTime(toStartOfWeek(day))"),
            Self::StartTimeMonth => Some("toDateTime(toStartOfMonth(day))"),
            Self::EnemyHero
            | Self::StartTimeHour
            | Self::GameTimeMin
            | Self::GameTimeNormalizedPercentage
            | Self::NetWorthBy1000
            | Self::NetWorthBy2000
            | Self::NetWorthBy3000
            | Self::NetWorthBy5000
            | Self::NetWorthBy10000
            | Self::FinalNetWorthBy1000
            | Self::FinalNetWorthBy2000
            | Self::FinalNetWorthBy3000
            | Self::FinalNetWorthBy5000
            | Self::FinalNetWorthBy10000
            | Self::ImbuedAbility => None,
        }
    }
}

/// How corrupted purchases are counted. Build 6712+: the Broker swaps a T3/T4 upgrade for a
/// corrupted version that keeps the normal item's id.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, Display, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum CorruptedItemsFilter {
    /// Only normal purchases. Corrupted purchases are left out.
    #[default]
    Exclude,
    /// Count corrupted purchases as purchases of the normal item.
    Include,
    /// Only corrupted purchases: stats for the corrupted variant of each item.
    Only,
}

/// How enhanced purchases are counted. Street Brawl only: some draft picks are the enhanced
/// version of an upgrade, which keeps the normal item's id.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, Display, PartialEq, Eq, Hash)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum EnhancedItemsFilter {
    /// Count enhanced purchases as purchases of the normal item.
    #[default]
    Include,
    /// Only normal purchases. Enhanced purchases are left out.
    Exclude,
    /// Only enhanced purchases: stats for the enhanced variant of each item.
    Only,
}

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(crate) struct ItemStatsQuery {
    /// Bucket allows you to group the stats by a specific field.
    #[serde(default)]
    #[param(inline)]
    bucket: BucketQuery,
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
    /// Filter matches based on the hero IDs. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    hero_ids: Option<Vec<u32>>,
    /// Filter matches based on the hero ID. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[deprecated(since = "0.1.0", note = "Use hero_ids instead")]
    hero_id: Option<u32>,
    /// Filter to matches where one or more of these heroes were on the opposing team. Comma separated. When set, returns "what items beat hero(es) X?" stats. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    enemy_hero_ids: Option<Vec<u32>>,
    /// When `true`, requires *all* of the specified `enemy_hero_ids` to be on the same enemy team. When `false` (default), matches if *any* of the specified hero(es) are on the enemy team. Ignored when `enemy_hero_ids` is unset.
    enemy_hero_ids_all_match: Option<bool>,
    /// Filter the specified enemy hero(es) by their final net worth. Ignored when `enemy_hero_ids` is unset.
    min_enemy_networth: Option<u64>,
    /// Filter the specified enemy hero(es) by their final net worth. Ignored when `enemy_hero_ids` is unset.
    max_enemy_networth: Option<u64>,
    /// When `true`, only counts buyers in the same `assigned_lane` as one of the specified enemy heroes. Ignored when `enemy_hero_ids` is unset. **Default:** `false`.
    same_lane_filter: Option<bool>,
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
    /// Filter players based on their final net worth.
    min_networth: Option<u64>,
    /// Filter players based on their final net worth.
    max_networth: Option<u64>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of *both* teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[param(minimum = 0, maximum = 116)]
    min_average_badge: Option<u8>,
    /// Filter matches based on the average badge level (tier = first digits, subtier = last digit) of *both* teams involved. See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[param(minimum = 0, maximum = 116)]
    max_average_badge: Option<u8>,
    /// Filter matches based on their ID.
    min_match_id: Option<u64>,
    /// Filter matches based on their ID.
    max_match_id: Option<u64>,
    /// Comma separated list of item ids to include. See more: <https://api.deadlock-api.com/v1/assets/items>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    include_item_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to exclude. See more: <https://api.deadlock-api.com/v1/assets/items>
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
    /// Only players who started the match with this hero build selected (the first build they had selected when the game started). Matches without a processed demo record no build. See more: <https://api.deadlock-api.com/v1/analytics/hero-build-stats/{hero_id}>
    hero_build_id: Option<u64>,
    /// The minimum number of matches played for an item to be included in the response.
    #[serde(default = "default_min_matches_u32")]
    #[param(minimum = 1, default = 20)]
    min_matches: Option<u32>,
    /// The maximum number of matches played for an item to be included in the response.
    #[serde(default)]
    #[param(minimum = 1)]
    max_matches: Option<u32>,
    /// Filter for matches with a specific player account ID.
    #[serde(default, deserialize_with = "steam_id::de::account_id_option")]
    #[deprecated(since = "0.1.0")]
    account_id: Option<u32>,
    /// Comma separated list of account ids to include
    #[param(inline, min_items = 1, max_items = 1_000)]
    #[serde(default, deserialize_with = "steam_id::de::account_ids_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    account_ids: Option<Vec<u32>>,
    /// Filter items bought after this game time (seconds).
    min_bought_at_s: Option<u32>,
    /// Filter items bought before this game time (seconds).
    max_bought_at_s: Option<u32>,
    /// Filter by purchase order. Each value is a comma-separated, ordered list of item
    /// ids (e.g. `1396247347,3977876567`). This is a *constraint*, not an inclusion
    /// filter: for each adjacent pair in the list, a match is excluded only when the
    /// player bought **both** items but bought the later one first. Builds missing
    /// either item are unaffected. Repeat the parameter for multiple independent
    /// orderings. See more: <https://api.deadlock-api.com/v1/assets/items>
    #[param(value_type = Option<Vec<String>>)]
    #[serde(
        default,
        deserialize_with = "comma_separated_chains_deserialize_option"
    )]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_chains()")
    )]
    item_order: Option<Vec<Vec<u32>>>,
    /// How to count corrupted items (build 6712+: a T3/T4 upgrade that the Broker swapped for a corrupted version with the same item id). `exclude`: only normal purchases. `include`: corrupted purchases count as the normal item. `only`: only corrupted purchases, so each row describes the corrupted variant of `item_id`. Compare it with the same request using `exclude`. Corrupted items only exist in matches from 2026-09-29 on, so `only` ignores earlier time and match-id bounds. `include` and `only` skip the pre-aggregated rollups, so those requests are slower. **Default:** `exclude`, or `include` if the deprecated `include_corrupted_items=true` is set.
    #[serde(default)]
    #[param(inline)]
    corrupted_items: Option<CorruptedItemsFilter>,
    /// Deprecated alias of `corrupted_items=include`. `corrupted_items` takes precedence when both are set.
    #[serde(default)]
    #[param(default = false)]
    #[deprecated(since = "0.1.0", note = "Use corrupted_items=include instead")]
    include_corrupted_items: Option<bool>,
    /// How to count enhanced items (Street Brawl only: a draft pick that is the enhanced version of an upgrade, with the same item id). `include`: enhanced purchases count as the normal item. `exclude`: only normal purchases. `only`: only enhanced purchases, so each row describes the enhanced variant of `item_id`. Compare it with the same request using `exclude`. Matches before 2026-04-08 do not record which purchases were enhanced, so `exclude` and `only` ignore earlier time and match-id bounds. `exclude` and `only` require `game_mode=street_brawl` and skip the pre-aggregated rollups, so those requests are slower. **Default:** `include`.
    #[serde(default)]
    #[param(inline)]
    enhanced_items: EnhancedItemsFilter,
}

impl_match_info!(ItemStatsQuery);

impl ItemStatsQuery {
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    fn corrupted_items(&self) -> CorruptedItemsFilter {
        self.corrupted_items.unwrap_or_else(|| {
            if self.include_corrupted_items == Some(true) {
                CorruptedItemsFilter::Include
            } else {
                CorruptedItemsFilter::Exclude
            }
        })
    }

    /// Whether corrupted purchases are counted at all. The rollups are built from
    /// `upgrades.*`, which has none, so such requests always go to the base table.
    fn reads_corrupted(&self) -> bool {
        self.corrupted_items() != CorruptedItemsFilter::Exclude
    }

    /// Whether the request is scoped to one or more accounts.
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    fn filters_accounts(&self) -> bool {
        self.account_id.is_some() || is_non_empty(self.account_ids.as_deref())
    }

    /// Whether purchases are split by the enhanced bit. The rollups have no such dimension,
    /// so such requests always go to the base table.
    fn filters_enhanced(&self) -> bool {
        self.enhanced_items != EnhancedItemsFilter::Include
    }

    /// Lower bounds the base query must apply on top of the requested ones: the first
    /// match that can contain a corrupted item for `corrupted_items=only`, and the first
    /// match that records the enhanced bit when filtering on it. `None` when no floor applies.
    fn min_bounds_floor(&self) -> Option<(i64, u64)> {
        let corrupted = (self.corrupted_items() == CorruptedItemsFilter::Only).then_some((
            CORRUPTED_ITEMS_MIN_UNIX_TIMESTAMP,
            CORRUPTED_ITEMS_MIN_MATCH_ID,
        ));
        let enhanced = self.filters_enhanced().then_some((
            ENHANCED_ITEMS_MIN_UNIX_TIMESTAMP,
            ENHANCED_ITEMS_MIN_MATCH_ID,
        ));
        corrupted.into_iter().chain(enhanced).reduce(core::cmp::max)
    }

    /// A time or match-id upper bound before the floor from [`Self::min_bounds_floor`]: the
    /// result is empty, so no query needs to run.
    fn range_is_empty(&self) -> bool {
        self.min_bounds_floor().is_some_and(|(min_ts, min_id)| {
            self.max_unix_timestamp.is_some_and(|v| v < min_ts)
                || self.max_match_id.is_some_and(|v| v < min_id)
        })
    }

    fn has_ability_order_filter(&self) -> bool {
        is_non_empty(self.ability_order_prefix.as_deref())
            || is_non_empty(self.ability_unlock_order_prefix.as_deref())
    }

    /// `hero_ids` with the deprecated single `hero_id` folded in.
    fn all_hero_ids(&self) -> Vec<u32> {
        #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
        with_legacy_id(self.hero_ids.as_deref(), self.hero_id)
    }

    /// `min_matches`/`max_matches` as `HAVING` predicates on `matches`.
    fn matches_having_clause(&self) -> String {
        having_clause(&range_filters(
            "matches",
            self.min_matches,
            self.max_matches,
        ))
    }
}

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct ItemStats {
    /// See more: <https://api.deadlock-api.com/v1/assets/items>
    pub item_id: u32,
    pub bucket: u32,
    pub wins: u64,
    pub losses: u64,
    pub matches: u64,
    players: u64,
    /// Average buy time in seconds (absolute)
    pub avg_buy_time_s: f64,
    /// Average sell time in seconds (absolute, for items that were sold)
    pub avg_sell_time_s: f64,
    /// Average buy time as percentage of match duration
    pub avg_buy_time_relative: f64,
    /// Average sell time as percentage of match duration (for items that were sold)
    pub avg_sell_time_relative: f64,
    /// How many of the `matches` purchases were sold again. `sold / matches` is the sell rate.
    #[serde(default)]
    pub sold: u64,
}

// All rollups below (`item_stats_agg_v3`, `item_cohort_stats_*_agg_v3`, `item_enemy_stats_agg_v2`)
// are built from the `upgrades.*` arrays, which exclude corrupted purchases (migration 42),
// and keep no per-purchase corruption or enhanced dimension: `corrupted_items` `include`/`only`
// and `enhanced_items` `exclude`/`only` requests always go to the base table.

/// How the item rollups (`item_stats_agg_v3`, the cohort and enemy rollups) cover a window: the
/// refresh job builds their last [`HORIZON_DAYS`] days, and reads fill in the rest from
/// `match_player` (see [`Coverage::Incremental`]).
const ITEM_ROLLUP_COVERAGE: Coverage = Coverage::Incremental {
    horizon_days: HORIZON_DAYS,
};

/// How far before the item rollups' built days a hero-filtered `item_stats_agg_v3` window may
/// start. Its base-table query reads the hero-led `item_stats_by_hero_mode_badge_v2` projection,
/// ~2.3% of the rows per hero, while the rollup's base-table rows scan whole days. Measured
/// against the base-table query: -22% CPU at 5 days, -16% at 10, +6% at 20, +29% at 30, +94%
/// at 80. Every other item rollup request is [`Reach::Unlimited`]: its base-table query scans
/// whole days too (no hero filter: -44% CPU at 80 days, -10% CPU and -66% memory all-time).
const HERO_FILTERED_REACH: Reach = Reach::Days(10);

/// Measure columns every item rollup shares, after its grain columns.
const ROLLUP_MEASURES: &str = "n_matches, n_wins, sum_buy_time, sum_buy_rel, sum_sold_time, n_sold, sum_sold_rel, players_state";

/// The `SELECT` over an item rollup source (`item_stats_agg_v3`, `item_cohort_stats_*_agg_v3` and
/// `item_enemy_stats_agg_v2` share their measures), from [`Rollup::source`]. The per-row averages
/// equal the base query's `avg()`/`avgIf()`: the denominators (`matches`, `n_sold`) are the same
/// counts. `players_state` is a `uniqCombined` state of `players_precision`, 12 for every item
/// rollup (migration 39; `item_stats_agg_v3` since 2026-12-08): merging plain uniq states was ~99%
/// of this query's CPU, and precision 14 ~90% on heavy windows.
/// The columns cache stays off, since it leaks these states ([`ROLLUP_STATE_SETTINGS`]).
fn rollup_query(
    source: &str,
    bucket_expr: &str,
    having_clause: &str,
    log_comment: &str,
    players_precision: u8,
) -> String {
    format!(
        "
SELECT
    item_id,
    {bucket_expr}    AS bucket,
    sum(n_wins)                            AS wins,
    toUInt64(sum(n_matches) - sum(n_wins)) AS losses,
    sum(n_matches)                         AS matches,
    uniqCombinedMerge({players_precision})(players_state)   AS players,
    sum(sum_buy_time) / sum(n_matches)                       AS avg_buy_time_s,
    if(sum(n_sold) = 0, 0, sum(sum_sold_time) / sum(n_sold)) AS avg_sell_time_s,
    sum(sum_buy_rel) / sum(n_matches)                        AS avg_buy_time_relative,
    if(sum(n_sold) = 0, 0, sum(sum_sold_rel) / sum(n_sold))  AS avg_sell_time_relative,
    sum(n_sold)                                              AS sold
FROM {source}
GROUP BY item_id, bucket
{having_clause}
ORDER BY item_id, bucket
SETTINGS log_comment = '{log_comment}', apply_patch_parts = 0{ROLLUP_STATE_SETTINGS}
        "
    )
}

/// The item-stats rollup, rebuilt per day by `services/cohort_agg_refresh.rs` from
/// [`item_stats_agg_select_body`]. Its columns are those of [`ITEM_STATS_AGG`], in order.
pub(crate) const ITEM_STATS_AGG_TABLE: &str = "default.item_stats_agg_v3";
pub(crate) const ITEM_STATS_AGG_STAGING: &str = "default.item_stats_agg_v3_staging";

/// `item_stats_agg_v3`: per day, mode, item, hero, team and badge.
const ITEM_STATS_AGG: Rollup<'static> = Rollup {
    table: ITEM_STATS_AGG_TABLE,
    grain: &[
        ("game_mode", "game_mode"),
        ("match_mode", "match_mode"),
        ("item_id", "CAST(upgrade_item_id, 'UInt32')"),
        ("hero_id", "hero_id"),
        ("team", "team"),
        ("least_badge", "ifNull(average_badge, 0)"),
        ("greatest_badge", "ifNull(average_badge, 65535)"),
        ("day", "toDate(start_time)"),
    ],
    measures: ROLLUP_MEASURES,
    coverage: ITEM_ROLLUP_COVERAGE,
};

/// The `item_stats_agg_v3` rows of the matches `where_clause` selects, grouped by the grain
/// columns of `grain_select`/`group_by`: a window's partial days, or a whole rollup day.
fn item_stats_agg_rows(
    EdgeRows {
        where_clause,
        grain_select,
        group_by,
    }: &EdgeRows,
) -> String {
    format!(
        "SELECT
    {grain_select}{ITEM_ROLLUP_MEASURES}
FROM default.match_player
ARRAY JOIN
    `upgrades.item_id` AS upgrade_item_id,
    `upgrades.game_time_s` AS buy_time,
    `upgrades.sold_time_s` AS sold_time
WHERE match_mode IN ('Ranked', 'Unranked') AND {where_clause} AND duration_s > 0 AND account_id != 0
GROUP BY {group_by}"
    )
}

/// The `item_stats_agg_v3` rows of the matches selected by `since_clause`, at the full grain and
/// in the table's column order. The refresh job builds the rollup's days with it.
pub(crate) fn item_stats_agg_select_body(since_clause: &str) -> String {
    item_stats_agg_rows(&EdgeRows::full_grain(ITEM_STATS_AGG.grain, since_clause))
}

/// The hero-less buy-time and net-worth rollups, rebuilt per day by
/// `services/cohort_agg_refresh.rs` from [`ItemBucketAgg::select_body`].
///
/// Without a buyer hero, `bucket=game_time_min` and the net-worth buckets read every purchase of
/// the window from the base table: 30 days took 210-290 CPU-s and mostly hit the 20 s limit
/// (#569). The cohort rollups' own-item rows (`cohort_item_id = item_id`) hold the same numbers,
/// but that filter cannot use their primary key: a 30-day read touched 127.5M rows for 564k and
/// deserialized their player states. These tables hold just those rows, with `uniqCombined(12)`
/// players (error ~1.6% instead of ~0.8%), whose 30-day merge took 4.7 CPU-s instead of 12.5 at
/// precision 14 in a local benchmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemBucketAgg {
    /// `item_stats_time_agg`: per day, mode, item and buy minute.
    Time,
    /// `item_stats_net_worth_agg`: per day, mode, item and net worth step of 1000.
    NetWorth,
}

/// `players_state` precision of the [`ItemBucketAgg`] tables ([`ITEM_BUCKET_ROLLUP_MEASURES`]).
const ITEM_BUCKET_PLAYERS_PRECISION: u8 = 12;

const ITEM_TIME_AGG: Rollup<'static> = Rollup {
    table: "default.item_stats_time_agg",
    grain: &[
        ("game_mode", "game_mode"),
        ("match_mode", "match_mode"),
        ("day", "toDate(start_time)"),
        ("item_id", "CAST(upgrade_item_id, 'UInt32')"),
        ("bucket_minute", "toUInt32(floor(buy_time / 60))"),
    ],
    measures: ROLLUP_MEASURES,
    coverage: ITEM_ROLLUP_COVERAGE,
};

const ITEM_NW_AGG: Rollup<'static> = Rollup {
    table: "default.item_stats_net_worth_agg",
    grain: &[
        ("game_mode", "game_mode"),
        ("match_mode", "match_mode"),
        ("day", "toDate(start_time)"),
        ("item_id", "CAST(upgrade_item_id, 'UInt32')"),
        (
            "bucket_net_worth",
            "toUInt32(floor(net_worth_at_buy / 1000) * 1000)",
        ),
    ],
    measures: ROLLUP_MEASURES,
    coverage: ITEM_ROLLUP_COVERAGE,
};

impl ItemBucketAgg {
    const fn rollup(self) -> &'static Rollup<'static> {
        match self {
            Self::Time => &ITEM_TIME_AGG,
            Self::NetWorth => &ITEM_NW_AGG,
        }
    }

    pub(crate) const fn table(self) -> &'static str {
        self.rollup().table
    }

    pub(crate) const fn staging(self) -> &'static str {
        match self {
            Self::Time => "default.item_stats_time_agg_staging",
            Self::NetWorth => "default.item_stats_net_worth_agg_staging",
        }
    }

    /// The rows of the matches `where_clause` selects, grouped by the grain columns of
    /// `grain_select`/`group_by`: a window's partial days, or a whole rollup day.
    fn rows(
        self,
        EdgeRows {
            where_clause,
            grain_select,
            group_by,
        }: &EdgeRows,
    ) -> String {
        let net_worth_join = match self {
            Self::Time => "",
            Self::NetWorth => ",\n    `upgrades.net_worth_at_buy` AS net_worth_at_buy",
        };
        format!(
            "SELECT
    {grain_select}{ITEM_BUCKET_ROLLUP_MEASURES}
FROM default.match_player
ARRAY JOIN
    `upgrades.item_id` AS upgrade_item_id,
    `upgrades.game_time_s` AS buy_time,
    `upgrades.sold_time_s` AS sold_time{net_worth_join}
WHERE match_mode IN ('Ranked', 'Unranked') AND {where_clause} AND duration_s > 0 AND account_id != 0
GROUP BY {group_by}"
        )
    }

    /// The rows of the matches selected by `since_clause`, at the full grain and in the table's
    /// column order. The refresh job builds the rollup's days with it.
    pub(crate) fn select_body(self, since_clause: &str) -> String {
        self.rows(&EdgeRows::full_grain(self.rollup().grain, since_clause))
    }
}

/// Builds a query against the [`ItemBucketAgg`] rollups for hero-less `bucket=game_time_min` and
/// net-worth bucket requests without granular filters, else `None`. Their grain has no hero,
/// badge or cohort item: anything filtering on those uses the base table or another rollup.
fn build_bucket_mv_query(query: &ItemStatsQuery) -> Option<String> {
    let (agg, bucket_expr) = match query.bucket {
        BucketQuery::GameTimeMin => (ItemBucketAgg::Time, "bucket_minute".to_owned()),
        BucketQuery::NetWorthBy1000 => (ItemBucketAgg::NetWorth, "bucket_net_worth".to_owned()),
        BucketQuery::NetWorthBy2000 => (
            ItemBucketAgg::NetWorth,
            net_worth_bucket("bucket_net_worth", 2000),
        ),
        BucketQuery::NetWorthBy3000 => (
            ItemBucketAgg::NetWorth,
            net_worth_bucket("bucket_net_worth", 3000),
        ),
        BucketQuery::NetWorthBy5000 => (
            ItemBucketAgg::NetWorth,
            net_worth_bucket("bucket_net_worth", 5000),
        ),
        BucketQuery::NetWorthBy10000 => (
            ItemBucketAgg::NetWorth,
            net_worth_bucket("bucket_net_worth", 10000),
        ),
        BucketQuery::NoBucket
        | BucketQuery::Hero
        | BucketQuery::Team
        | BucketQuery::EnemyHero
        | BucketQuery::AvgBadge
        | BucketQuery::StartTimeHour
        | BucketQuery::StartTimeDay
        | BucketQuery::StartTimeWeek
        | BucketQuery::StartTimeMonth
        | BucketQuery::GameTimeNormalizedPercentage
        | BucketQuery::FinalNetWorthBy1000
        | BucketQuery::FinalNetWorthBy2000
        | BucketQuery::FinalNetWorthBy3000
        | BucketQuery::FinalNetWorthBy5000
        | BucketQuery::FinalNetWorthBy10000
        | BucketQuery::ImbuedAbility => return None,
    };

    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let unsupported = !query.all_hero_ids().is_empty()
        || query.account_id.is_some()
        || is_non_empty(query.account_ids.as_deref())
        || is_non_empty(query.enemy_hero_ids.as_deref())
        || is_non_empty(query.include_item_ids.as_deref())
        || is_non_empty(query.exclude_item_ids.as_deref())
        || query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_bought_at_s.is_some()
        || query.max_bought_at_s.is_some()
        || is_non_empty(query.item_order.as_deref())
        || query.has_ability_order_filter()
        || query.hero_build_id.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some()
        || query
            .min_average_badge
            .is_some_and(|v| v > MIN_FILTERING_AVERAGE_BADGE)
        || query
            .max_average_badge
            .is_some_and(|v| v < MAX_FILTERING_AVERAGE_BADGE)
        || query.reads_corrupted()
        || query.filters_enhanced()
        || !MatchMode::is_agg_servable(query.match_mode.as_deref());
    if unsupported {
        return None;
    }

    let rollup = agg.rollup();
    if !rollup.serves(query.min_unix_timestamp, Reach::Unlimited) {
        return None;
    }

    let split = DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp)?;

    // Badge filters were declined above: the grain has no badge.
    let filters = RollupFilters::new(
        query.game_mode.as_deref(),
        query.match_mode.as_deref(),
        None,
        None,
    );
    let source = rollup.source(
        &split,
        &filters,
        &format!("item_id, {bucket_expr}"),
        |edge| agg.rows(edge),
    );

    Some(rollup_query(
        &source,
        &bucket_expr,
        &query.matches_having_clause(),
        "item_stats_bucket_mv",
        ITEM_BUCKET_PLAYERS_PRECISION,
    ))
}

/// Builds a query against the pre-aggregated `item_stats_agg_v3` rollup when the
/// request falls within the "global meta" subset it materializes, else `None`
/// (the caller then uses the base-table query). See [`ITEM_STATS_AGG`] for the grain; the
/// checks below list what is and isn't covered.
fn build_mv_query(query: &ItemStatsQuery) -> Option<String> {
    let bucket_expr = query.bucket.mv_bucket_expr()?;

    // The view only covers the shared, non-personalized subset. Anything needing
    // per-purchase data, item-set membership, per-account/enemy context, or a
    // dimension not in the grain (sub-day time, match_id, duration, final net
    // worth, buy time), or a match mode the view does not ingest, must use the base table.
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let personalized = query.account_id.is_some()
        || is_non_empty(query.account_ids.as_deref())
        || is_non_empty(query.enemy_hero_ids.as_deref())
        || is_non_empty(query.include_item_ids.as_deref())
        || is_non_empty(query.exclude_item_ids.as_deref());
    let unsupported_filter = query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_bought_at_s.is_some()
        || query.max_bought_at_s.is_some()
        || is_non_empty(query.item_order.as_deref())
        || query.has_ability_order_filter()
        || query.hero_build_id.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some()
        || query.reads_corrupted()
        || query.filters_enhanced()
        || !MatchMode::is_agg_servable(query.match_mode.as_deref());
    if personalized || unsupported_filter {
        return None;
    }

    let hero_ids = query.all_hero_ids();
    let reach = if hero_ids.is_empty() {
        Reach::Unlimited
    } else {
        HERO_FILTERED_REACH
    };
    if !ITEM_STATS_AGG.serves(query.min_unix_timestamp, reach) {
        return None;
    }

    let split = DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp)?;

    let mut filters = RollupFilters::new(
        query.game_mode.as_deref(),
        query.match_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    );
    if !hero_ids.is_empty() {
        let hero_filter = format!("hero_id IN ({})", id_list(&hero_ids));
        filters.rollup.push(hero_filter.clone());
        filters.base.push(hero_filter);
    }
    let source = ITEM_STATS_AGG.source(
        &split,
        &filters,
        &format!("item_id, {bucket_expr}"),
        item_stats_agg_rows,
    );

    Some(rollup_query(
        &source,
        bucket_expr,
        &query.matches_having_clause(),
        "item_stats_mv",
        ITEM_PLAYERS_PRECISION,
    ))
}

/// `item_cohort_stats_time_agg_v3`: per day, mode, cohort item, item and buy minute.
const COHORT_TIME_AGG: Rollup<'static> = Rollup {
    table: "default.item_cohort_stats_time_agg_v3",
    grain: &[
        ("game_mode", "game_mode"),
        ("match_mode", "match_mode"),
        ("day", "toDate(start_time)"),
        ("cohort_item_id", "cohort_item_id"),
        ("item_id", "item_id"),
        ("bucket_minute", "toUInt32(floor(buy_time / 60))"),
    ],
    measures: ROLLUP_MEASURES,
    coverage: ITEM_ROLLUP_COVERAGE,
};

/// `item_cohort_stats_net_worth_agg_v3`: per day, mode, cohort item, item and net worth step.
const COHORT_NW_AGG: Rollup<'static> = Rollup {
    table: "default.item_cohort_stats_net_worth_agg_v3",
    grain: &[
        ("game_mode", "game_mode"),
        ("match_mode", "match_mode"),
        ("day", "toDate(start_time)"),
        ("cohort_item_id", "cohort_item_id"),
        ("item_id", "item_id"),
        (
            "bucket_net_worth",
            "toUInt32(floor(net_worth_at_buy / 1000) * 1000)",
        ),
    ],
    measures: ROLLUP_MEASURES,
    coverage: ITEM_ROLLUP_COVERAGE,
};

/// `item_enemy_stats_agg_v2`: per day, mode, enemy hero, badge and item.
const ENEMY_AGG: Rollup<'static> = Rollup {
    table: ENEMY_AGG_TABLE,
    grain: &[
        ("game_mode", "game_mode"),
        ("match_mode", "match_mode"),
        ("day", "toDate(start_time)"),
        ("enemy_hero_id", "enemy_hero_id"),
        ("least_badge", "ifNull(average_badge, 0)"),
        ("greatest_badge", "ifNull(average_badge, 65535)"),
        ("item_id", "CAST(upgrade_item_id, 'UInt32')"),
    ],
    measures: ROLLUP_MEASURES,
    coverage: ITEM_ROLLUP_COVERAGE,
};

/// Bucket support against the cohort rollups: returns the rollup and the
/// bucket expression, or `None` for buckets they cannot serve. The time-grained
/// view stores per-minute buckets, so any coarser grouping (no bucket, start-time
/// day/week/month) merges its states exactly; the net-worth view stores step-1000
/// buckets, so the wider steps (all multiples of 1000) re-bucket exactly.
fn cohort_mv_bucket(bucket: BucketQuery) -> Option<(&'static Rollup<'static>, String)> {
    match bucket {
        BucketQuery::NoBucket => Some((&COHORT_TIME_AGG, "toUInt32(0)".to_owned())),
        BucketQuery::StartTimeDay => {
            Some((&COHORT_TIME_AGG, "toStartOfDay(toDateTime(day))".to_owned()))
        }
        BucketQuery::StartTimeWeek => Some((
            &COHORT_TIME_AGG,
            "toDateTime(toStartOfWeek(day))".to_owned(),
        )),
        BucketQuery::StartTimeMonth => Some((
            &COHORT_TIME_AGG,
            "toDateTime(toStartOfMonth(day))".to_owned(),
        )),
        BucketQuery::GameTimeMin => Some((&COHORT_TIME_AGG, "bucket_minute".to_owned())),
        BucketQuery::NetWorthBy1000 => Some((&COHORT_NW_AGG, "bucket_net_worth".to_owned())),
        BucketQuery::NetWorthBy2000 => {
            Some((&COHORT_NW_AGG, net_worth_bucket("bucket_net_worth", 2000)))
        }
        BucketQuery::NetWorthBy3000 => {
            Some((&COHORT_NW_AGG, net_worth_bucket("bucket_net_worth", 3000)))
        }
        BucketQuery::NetWorthBy5000 => {
            Some((&COHORT_NW_AGG, net_worth_bucket("bucket_net_worth", 5000)))
        }
        BucketQuery::NetWorthBy10000 => {
            Some((&COHORT_NW_AGG, net_worth_bucket("bucket_net_worth", 10000)))
        }
        // Hero/team/badge/imbued ability need dimensions the cohort grain dropped; the normalized
        // game-time bucket needs per-match duration; sub-day windows need
        // sub-day resolution.
        BucketQuery::Hero
        | BucketQuery::Team
        | BucketQuery::EnemyHero
        | BucketQuery::AvgBadge
        | BucketQuery::StartTimeHour
        | BucketQuery::GameTimeNormalizedPercentage
        | BucketQuery::FinalNetWorthBy1000
        | BucketQuery::FinalNetWorthBy2000
        | BucketQuery::FinalNetWorthBy3000
        | BucketQuery::FinalNetWorthBy5000
        | BucketQuery::FinalNetWorthBy10000
        | BucketQuery::ImbuedAbility => None,
    }
}

/// Builds a query against the `item_cohort_stats_*_agg` rollups for the
/// single-cohort-item shape (`include_item_ids` with exactly one id and no
/// granular filters), else `None`. This is the shape that otherwise full-scans
/// the base table: the hasAll cohort filter cannot prune any granule.
fn build_cohort_mv_query(query: &ItemStatsQuery) -> Option<String> {
    let cohort_item_id = match query.include_item_ids.as_deref() {
        Some([id]) => *id,
        _ => return None,
    };
    let (rollup, bucket_expr) = cohort_mv_bucket(query.bucket)?;

    // The rollup grain is (game_mode, day, cohort_item, item, bucket); anything
    // outside it falls back. Badge bounds use the same >11 / <116 no-op guards
    // as MatchInfoFilters. Hero-filtered cohort queries are deliberately
    // excluded: they are served fast by the base-table projection.
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let unsupported = query.hero_id.is_some()
        || is_non_empty(query.hero_ids.as_deref())
        || query.account_id.is_some()
        || is_non_empty(query.account_ids.as_deref())
        || is_non_empty(query.enemy_hero_ids.as_deref())
        || is_non_empty(query.exclude_item_ids.as_deref())
        || query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_bought_at_s.is_some()
        || query.max_bought_at_s.is_some()
        || is_non_empty(query.item_order.as_deref())
        || query.has_ability_order_filter()
        || query.hero_build_id.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some()
        || query
            .min_average_badge
            .is_some_and(|v| v > MIN_FILTERING_AVERAGE_BADGE)
        || query
            .max_average_badge
            .is_some_and(|v| v < MAX_FILTERING_AVERAGE_BADGE)
        || query.reads_corrupted()
        || query.filters_enhanced()
        || !MatchMode::is_agg_servable(query.match_mode.as_deref());
    if unsupported {
        return None;
    }

    if !rollup.serves(query.min_unix_timestamp, Reach::Unlimited) {
        return None;
    }

    let split = DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp)?;

    // Badge filters were declined above: the cohort grain has no badge.
    let mut filters = RollupFilters::new(
        query.game_mode.as_deref(),
        query.match_mode.as_deref(),
        None,
        None,
    );
    filters
        .rollup
        .push(format!("cohort_item_id = {cohort_item_id}"));
    // Only the cohort item's owners fan out to it. The refresh job's rows keep the full grain,
    // which this filter already keeps small.
    filters
        .base
        .push(format!("has(items.item_id, {cohort_item_id})"));
    let rollup_rows = cohort_rollup_rows(rollup.table)?;
    let source = rollup.source(
        &split,
        &filters,
        &format!("item_id, {bucket_expr}"),
        |edge| rollup_rows(&edge.where_clause),
    );

    Some(rollup_query(
        &source,
        &bucket_expr,
        &query.matches_having_clause(),
        "item_stats_cohort_mv",
        COHORT_PLAYERS_PRECISION,
    ))
}

/// Builds a query against the `item_enemy_stats_agg_v2` rollup for the plain "what
/// beats hero X" shape (exactly one enemy hero, no granular filters), else `None`.
/// On the base table this shape decompresses the item arrays of the whole window:
/// the enemy hero is in ~20% of matches, spread evenly, so no granule is skipped.
///
/// It also serves `bucket=enemy_hero` without an enemy filter: every enemy hero's rows, grouped
/// by enemy hero. With an enemy filter, that bucket needs the filtered matches' whole enemy
/// team, which the rollup does not keep.
fn build_enemy_mv_query(query: &ItemStatsQuery) -> Option<String> {
    let enemy_hero_ids = query
        .enemy_hero_ids
        .as_deref()
        .filter(|ids| !ids.is_empty());
    // Hero/team are not in the rollup grain; hero-filtered enemy queries are
    // served fast by the base-table projection.
    let (enemy_hero_id, bucket_expr) = match (enemy_hero_ids, query.bucket) {
        (None, BucketQuery::EnemyHero) => (None, "toUInt32(enemy_hero_id)"),
        (_, BucketQuery::Hero | BucketQuery::Team | BucketQuery::EnemyHero) | (None, _) => {
            return None;
        }
        (Some([first, rest @ ..]), bucket) if rest.iter().all(|id| id == first) => {
            (Some(*first), bucket.mv_bucket_expr()?)
        }
        (Some(_), _) => return None,
    };

    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let unsupported = query.hero_id.is_some()
        || is_non_empty(query.hero_ids.as_deref())
        || query.account_id.is_some()
        || is_non_empty(query.account_ids.as_deref())
        || query.min_enemy_networth.is_some()
        || query.max_enemy_networth.is_some()
        || query.same_lane_filter == Some(true)
        || is_non_empty(query.include_item_ids.as_deref())
        || is_non_empty(query.exclude_item_ids.as_deref())
        || query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_bought_at_s.is_some()
        || query.max_bought_at_s.is_some()
        || is_non_empty(query.item_order.as_deref())
        || query.has_ability_order_filter()
        || query.hero_build_id.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some()
        || query.reads_corrupted()
        || query.filters_enhanced()
        || !MatchMode::is_agg_servable(query.match_mode.as_deref());
    if unsupported {
        return None;
    }

    if !ENEMY_AGG.serves(query.min_unix_timestamp, Reach::Unlimited) {
        return None;
    }

    let split = DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp)?;

    let mut filters = RollupFilters::new(
        query.game_mode.as_deref(),
        query.match_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    );
    if let Some(enemy_hero_id) = enemy_hero_id {
        filters
            .rollup
            .push(format!("enemy_hero_id = {enemy_hero_id}"));
    }
    // The refresh job's rows keep the full grain, which the enemy hero filter already keeps
    // small. Only the buyers facing the enemy hero's team are aggregated.
    let source = ENEMY_AGG.source(
        &split,
        &filters,
        &format!("item_id, {bucket_expr}"),
        |edge| enemy_hero_select_body(&edge.where_clause, enemy_hero_id),
    );

    Some(rollup_query(
        &source,
        bucket_expr,
        &query.matches_having_clause(),
        "item_stats_enemy_mv",
        ENEMY_PLAYERS_PRECISION,
    ))
}

/// Tracing companion to [`build_cohort_mv_query`]: for a single-cohort-item request
/// that still reached the base table, names the first condition that kept it off the
/// `item_cohort_stats_*_agg` rollups. `"eligible"` means the rollup was not declined
/// (so a routed query must have errored and fallen back). Keep the checks in sync with
/// `build_cohort_mv_query`'s `None` branches; diagnostic only, no effect on results.
#[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
fn cohort_mv_skip_reason(query: &ItemStatsQuery) -> &'static str {
    let reasons = [
        (
            !matches!(query.include_item_ids.as_deref(), Some([_])),
            "not_single_item",
        ),
        (cohort_mv_bucket(query.bucket).is_none(), "bucket"),
        (
            query.hero_id.is_some() || is_non_empty(query.hero_ids.as_deref()),
            "hero",
        ),
        (
            query.account_id.is_some() || is_non_empty(query.account_ids.as_deref()),
            "account",
        ),
        (is_non_empty(query.enemy_hero_ids.as_deref()), "enemy"),
        (
            is_non_empty(query.exclude_item_ids.as_deref()),
            "exclude_items",
        ),
        (
            query.min_networth.is_some() || query.max_networth.is_some(),
            "networth",
        ),
        (
            query.min_duration_s.is_some() || query.max_duration_s.is_some(),
            "duration",
        ),
        (
            query.min_bought_at_s.is_some() || query.max_bought_at_s.is_some(),
            "bought_at",
        ),
        (is_non_empty(query.item_order.as_deref()), "item_order"),
        (query.has_ability_order_filter(), "ability_order"),
        (query.hero_build_id.is_some(), "hero_build"),
        (
            query.min_match_id.is_some() || query.max_match_id.is_some(),
            "match_id",
        ),
        (
            !MatchMode::is_agg_servable(query.match_mode.as_deref()),
            "match_mode",
        ),
        (
            query
                .min_average_badge
                .is_some_and(|v| v > MIN_FILTERING_AVERAGE_BADGE),
            "badge",
        ),
        (
            query
                .max_average_badge
                .is_some_and(|v| v < MAX_FILTERING_AVERAGE_BADGE),
            "badge",
        ),
        (
            query.corrupted_items() == CorruptedItemsFilter::Include,
            "include_corrupted",
        ),
        (
            query.corrupted_items() == CorruptedItemsFilter::Only,
            "only_corrupted",
        ),
        (query.filters_enhanced(), "enhanced"),
        (
            !COHORT_TIME_AGG.serves(query.min_unix_timestamp, Reach::Unlimited),
            "horizon",
        ),
        (
            DaySplit::new(query.min_unix_timestamp, query.max_unix_timestamp).is_none(),
            "no_whole_day",
        ),
    ];
    reasons
        .into_iter()
        .find_map(|(hit, reason)| hit.then_some(reason))
        .unwrap_or("eligible")
}

/// Builds the conditional build-order predicate for a single ordered `chain`, or
/// `None` for a no-op chain (fewer than 2 ids).
///
/// For each adjacent pair `(a, b)` the match is excluded **only** when the player
/// bought both `a` and `b` and bought `b` before `a`; builds missing either item are
/// left untouched (this is a constraint, not a presence filter). Ties are lenient:
/// equal first-purchase times (`<=`) are not treated as a violation. `indexOf` returns
/// the first occurrence, so the comparison is on each item's *first* purchase time; the
/// `NOT has(...)` guards make the absent-item case (where `indexOf` is 0) pass.
///
/// `from_upgrades` reads shop items from `upgrades.*` ([`item_owned_sql`]); only for scans that
/// never use a projection.
fn item_order_predicate(chain: &[u32], from_upgrades: bool) -> Option<String> {
    if chain.len() < 2 {
        return None;
    }
    let owned = |id: u32| {
        if from_upgrades {
            item_owned_sql(id)
        } else {
            format!("has(items.item_id, {id})")
        }
    };
    let first_buy = |id: u32| {
        if from_upgrades {
            item_first_buy_sql(id)
        } else {
            format!("arrayElement(items.game_time_s, indexOf(items.item_id, {id}))")
        }
    };
    let clause = chain
        .iter()
        .tuple_windows()
        .map(|(&a, &b)| {
            format!(
                "(NOT {} OR NOT {} OR {} <= {})",
                owned(a),
                owned(b),
                first_buy(a),
                first_buy(b),
            )
        })
        .join(" AND ");
    // Each adjacent-pair clause is already parenthesized; AND-joining them yields a
    // valid predicate element (join_filters AND-joins it with the other filters).
    Some(clause)
}

/// Validates `item_order` chains, rejecting degenerate or oversized input with a `400`.
/// Each chain must list at least two item ids that are not all identical, and both the
/// chain count and per-chain length are bounded to keep the generated SQL small.
fn validate_item_order(chains: Option<&[Vec<u32>]>) -> APIResult<()> {
    let Some(chains) = chains else {
        return Ok(());
    };
    let bad_request = |message: &str| APIError::status_msg(StatusCode::BAD_REQUEST, message);
    if chains.len() > MAX_ITEM_ORDER_CHAINS {
        return Err(bad_request("Too many item_order constraints"));
    }
    for chain in chains {
        if chain.len() < 2 {
            return Err(bad_request("Each item_order must list at least 2 item ids"));
        }
        if chain.len() > MAX_ITEM_ORDER_LEN {
            return Err(bad_request("An item_order chain has too many item ids"));
        }
        if chain.iter().all_equal() {
            return Err(bad_request(
                "An item_order chain must use distinct item ids",
            ));
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    clippy::option_if_let_else,
    reason = "one linear query builder with long optional CTEs reads clearer than split helpers"
)]
fn build_query(query: &ItemStatsQuery) -> String {
    let corrupted_items = query.corrupted_items();
    let only_corrupted = corrupted_items == CorruptedItemsFilter::Only;
    let enhanced_items = query.enhanced_items;
    /* ---------- match_info filters ----------
     *
     * `corrupted_items=only`: no match before build 6712 can match, so raise the lower bounds
     * to the first possible match. `enhanced_items` `exclude`/`only`: matches before the
     * enhanced bit was recorded cannot be classified, so raise them to the first such match.
     * The `match_id` bound prunes whole partitions, for the base table and for the hero-led
     * projection alike. The projection has no `start_time` index, so without that bound it
     * would read every hero row of the table. All windows that start before the floor also
     * produce the same SQL, so they share one cache entry.
     */
    let (min_unix_timestamp, min_match_id) = match query.min_bounds_floor() {
        Some((floor_ts, floor_id)) => (
            Some(
                query
                    .min_unix_timestamp
                    .map_or(floor_ts, |v| v.max(floor_ts)),
            ),
            Some(query.min_match_id.map_or(floor_id, |v| v.max(floor_id))),
        ),
        None => (query.min_unix_timestamp, query.min_match_id),
    };
    let scope = MatchScope::new(
        query.match_mode.as_deref(),
        query.game_mode.as_deref(),
        MatchInfoFilters {
            min_unix_timestamp,
            min_match_id,
            ..query.match_info()
        },
    );
    let scope_filters = scope.sql();

    /* ---------- match_player filters ---------- */
    let hero_ids = query.all_hero_ids();
    let has_buyer_hero_filter = !hero_ids.is_empty();
    // Whether the main scan reads `items.*` rather than the materialized `upgrades.*`; see the
    // projection notes below.
    let use_items_arrays =
        has_buyer_hero_filter || query.reads_corrupted() || query.filters_enhanced();
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let player_filter_inputs = PlayerFilters {
        hero_ids: Some(&hero_ids),
        account_id: query.account_id,
        account_ids: query.account_ids.as_deref(),
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        include_item_ids: query.include_item_ids.as_deref(),
        exclude_item_ids: query.exclude_item_ids.as_deref(),
        items_from_upgrades: !use_items_arrays,
        ability_order_prefix: query.ability_order_prefix.as_deref(),
        ability_unlock_order_prefix: query.ability_unlock_order_prefix.as_deref(),
        hero_build_id: query.hero_build_id,
        ..Default::default()
    };
    let mut player_filters = player_filter_inputs.build();
    player_filters.extend(account_match_prefilter(player_filter_inputs, &scope));
    player_filters.extend(range_filters(
        "buy_time",
        query.min_bought_at_s,
        query.max_bought_at_s,
    ));
    if let Some(chains) = &query.item_order {
        player_filters.extend(
            chains
                .iter()
                .filter_map(|c| item_order_predicate(c, !use_items_arrays)),
        );
    }
    let player_filters = join_filters(&player_filters);

    /* ---------- misc ---------- */
    // A buyer hero filter without an account filter is served by the hero-led projection,
    // which lacks `items.net_worth_at_buy`, so the net worth is computed from its `stats.*`.
    // Account-filtered queries can read the base table through the match_id prefilter,
    // where the precomputed column stays far cheaper than the `stats.*` arrays.
    let inline_net_worth = has_buyer_hero_filter && !query.filters_accounts();
    let bucket_expr = query.bucket.get_select_clause(if inline_net_worth {
        NET_WORTH_AT_BUY_INLINE_EXPR
    } else {
        NET_WORTH_AT_BUY_EXPR
    });
    let having_clause = query.matches_having_clause();

    /* ---------- enemy-team filter (optional) ---------- */
    let enemy_hero_ids = query
        .enemy_hero_ids
        .as_deref()
        .filter(|ids| !ids.is_empty());
    let (enemy_cte, enemy_prewhere) = if let Some(ids) = enemy_hero_ids {
        let unique_ids: Vec<u32> = ids.iter().copied().sorted().dedup().collect();
        let all_match = query.enemy_hero_ids_all_match == Some(true);
        let same_lane = query.same_lane_filter == Some(true);
        let enemy_networth =
            query.min_enemy_networth.is_some() || query.max_enemy_networth.is_some();
        if same_lane || enemy_networth {
            enemy_team_semi_join(&scope_filters, &unique_ids, all_match, same_lane, query)
        } else {
            // Every row carries its opposing team's heroes in `enemy_hero_ids` (sorted, distinct;
            // filled at ingest), so the filter is a per-row test in PREWHERE: no second scan of
            // the enemy heroes' rows and no IN set built before the scan. The hero-led projection
            // `item_stats_by_hero_mode_badge_v5` stores the column. Measured locally on a buyer
            // hero against the semi-join below, same rows: any of 6 enemies -13% CPU, -27% wall;
            // 1 enemy -14% CPU, -26% wall; all of 3 -65% CPU, -41% wall. On prod the semi-join was
            // about half the CPU of 90-day, 6-enemy requests.
            let pred = match unique_ids.as_slice() {
                [id] => format!("has(enemy_hero_ids, {id})"),
                _ if all_match => format!("hasAll(enemy_hero_ids, [{}])", id_list(&unique_ids)),
                _ => format!("hasAny(enemy_hero_ids, [{}])", id_list(&unique_ids)),
            };
            (String::new(), format!("\n        AND {pred}"))
        }
    } else {
        (String::new(), String::new())
    };

    /* ---------- enemy hero bucket (optional) ----------
     *
     * `bucket=enemy_hero` fans each buyer row out over its opposing team's heroes, which the row
     * carries in `enemy_hero_ids`. Measured locally on a buyer hero against the previous join to
     * per-(match, team) rosters built from a second scan of the buyer's matches: same rows,
     * -41% CPU, -54% memory.
     */
    let enemy_bucket = query.bucket == BucketQuery::EnemyHero;
    // The fan-out makes the GROUP BY the main cost, so it runs on one `UInt16`: the item's 1-based
    // position in `u_ids` and the `UInt8` enemy hero id, decoded after the aggregation. Measured on
    // prod (2026-12-29, one hero, 12 days, 10 interleaved pairs): -16% CPU, same rows. Only for
    // `items.*` scans, whose `t_upgrades` filter guarantees that every item has a position. Without
    // the fan-out the packed key gained nothing.
    let packed_enemy_key = enemy_bucket && use_items_arrays;

    /* ---------- final query ----------
     *
     * Flat parallel ARRAY JOIN avoids the per-row temporary tuple array that
     * `arrayZip(...) AS tpl` allocates. The `items.item_id`, `items.game_time_s`
     * and `items.sold_time_s` arrays are joined in lockstep; the alias names
     * (`item_id`, `buy_time`, `sold_time`) shadow but do not consume the
     * originals, so `hasAll(items.item_id, ...)` / `not hasAny(items.item_id, ...)`
     * (emitted by PlayerFilters for include/exclude_item_ids) still see the
     * full per-row arrays.
     */
    let mut settings = vec!["log_comment = 'item_stats'", "apply_patch_parts = 0"];
    /*
     * The hero-led `item_stats_by_hero_mode_badge_v2` projection is sorted hero_id-first
     * and has no `start_time` index, so a query WITHOUT a buyer hero filter cannot prune
     * it. It reads the whole projection of every partition that survives partition pruning,
     * whatever the time window. Measured: 42.4M rows for a 1-day window while v2 covered
     * partitions 95..108, and ~350M once it covers the table. The base table serves the same
     * no-hero shapes far more cheaply through its skip indexes (idx_start_time minmax
     * for the time window, account_id bloom for account filters): benchmarked at ~5-8x
     * less I/O and wall time for item-, badge-, and account-filtered no-hero queries.
     *
     * Hero-filtered queries keep the projection: hero_id is its most selective prefix
     * (~2.3% per hero), so we disable projections only when there is no buyer hero
     * filter. The single near-neutral case is an all-time query (no start_time bound),
     * where the base table cannot prune by time. It still reads less I/O there, and such
     * queries are rare.
     *
     * (Originally this carve-out covered only account-only shapes; it was generalized to
     * all no-hero shapes after benchmarking the projection vs base-table access paths.)
     *
     * An enemy filter that needs the enemy-team CTE (enemy net worth or same lane) counts too,
     * even though the buyer side has no hero predicate: the CTE selects on `hero_id`, which is exactly the
     * projection's leading key, so it prunes to ~1.1k marks instead of ~38k. The
     * main ARRAY JOIN scan reads `upgrades.*`, which the projection does not
     * store, so it falls back to the base table on its own. With `corrupted_items`
     * `include`/`only`, the main scan reads `items.*` instead. The projection does store
     * those arrays, so ClickHouse could pick it without a hero predicate (a full projection
     * scan). Projections therefore stay off for those opt-in cases, and for `enhanced_items`
     * `exclude`/`only`, which read `items.*` too.
     */
    if !has_buyer_hero_filter && (enemy_cte.is_empty() || use_items_arrays) {
        settings.push("optimize_use_projections = 0");
    }
    // The enemy semi-join's IN set holds every (match, team) the enemy heroes played in the
    // window, ~2M for a popular hero over 7 weeks. Because it leads with `match_id`, every key
    // condition (sorting key, partition key) copies and sorts it to prune by it, and it never
    // prunes: those matches are spread over every granule. Not building that index keeps the
    // same rows and bytes. Measured on hero vs enemy hero weekly buckets: -36% wall, -17% CPU,
    // -10% memory; on the base-table no-hero shape no significant change.
    if !enemy_cte.is_empty() {
        settings.push("use_index_for_in_with_subqueries = 0");
    }
    let settings_clause = settings.join(", ");
    // `corrupted_items=only`: skip players without any corrupted purchase before the item
    // arrays are read. The predicate only needs `items.upgrade_info`, a small, low-entropy
    // column, and ClickHouse moves it to PREWHERE on its own. In the enemy case, which has
    // its own PREWHERE, it goes there explicitly. Measured on partition 108: 153 MiB read
    // instead of 545 MiB.
    // `enhanced_items=only` does the same with the enhanced bit.
    let has_variant_filter = [
        only_corrupted.then(|| corrupted_sql("u")),
        (enhanced_items == EnhancedItemsFilter::Only).then(|| enhanced_sql("u")),
    ]
    .into_iter()
    .flatten()
    .map(|pred| format!(" AND arrayExists(u -> {pred}, items.upgrade_info)"))
    .join("");
    let match_filters = format!("{scope_filters}{has_variant_filter}");
    // With an enemy filter the match filters move to PREWHERE alongside the semi-join, so
    // the array-joined `WHERE` only keeps the predicates that need the joined aliases.
    let (prewhere_clause, where_match_filters) = if enemy_prewhere.is_empty() {
        (String::new(), match_filters.as_str())
    } else {
        (
            format!("PREWHERE {match_filters}{enemy_prewhere}\n"),
            "true",
        )
    };
    /*
     * The no-hero path reads the materialized `upgrades.*` columns (migrations 30
     * and 42): upgrade-only elements with buy_time > 0 that are not corrupted, baked
     * in at insert time, so the `item_id IN t_upgrades AND buy_time > 0` filter and
     * ~47% of the array bytes disappear. The hero-filtered path must keep `items.*`
     * + the query-time filter: it is served by the item_stats_by_hero_mode_badge_v2
     * projection, which does not contain the upgrades.* columns, so referencing them
     * would silently disable the projection. Its corrupted-item filter reads
     * `items.upgrade_info`, which the _v2 projection (migration 42) carries.
     *
     * `corrupted_items` `include`/`only` also need `items.*`, because `upgrades.*` has no
     * corrupted purchases, and `enhanced_items` `exclude`/`only` need `items.upgrade_info`.
     */
    let (items_array_join, upgrade_filter, nw_col, imbued_col) = if use_items_arrays {
        let corrupted_filter = match corrupted_items {
            CorruptedItemsFilter::Include => None,
            CorruptedItemsFilter::Exclude => Some(not_corrupted_sql("upgrade_info")),
            CorruptedItemsFilter::Only => Some(corrupted_sql("upgrade_info")),
        };
        let enhanced_filter = match enhanced_items {
            EnhancedItemsFilter::Include => None,
            EnhancedItemsFilter::Exclude => Some(not_enhanced_sql("upgrade_info")),
            EnhancedItemsFilter::Only => Some(enhanced_sql("upgrade_info")),
        };
        let variant_filters: Vec<String> = corrupted_filter
            .into_iter()
            .chain(enhanced_filter)
            .collect();
        let (upgrade_info_join, variant_filter) = if variant_filters.is_empty() {
            (String::new(), String::new())
        } else {
            (
                ",\n    items.upgrade_info AS upgrade_info".to_owned(),
                join_filters(&variant_filters),
            )
        };
        (
            format!(
                "items.item_id      AS item_id,\n    items.game_time_s  AS buy_time,\n    items.sold_time_s  AS sold_time{upgrade_info_join}"
            ),
            format!("\n    AND item_id IN t_upgrades AND buy_time > 0{variant_filter}"),
            ",\n    `items.net_worth_at_buy` AS net_worth_at_buy",
            "items.imbued_ability_id",
        )
    } else {
        (
            "`upgrades.item_id`      AS item_id,\n    `upgrades.game_time_s`  AS buy_time,\n    `upgrades.sold_time_s`  AS sold_time".to_owned(),
            String::new(),
            ",\n    `upgrades.net_worth_at_buy` AS net_worth_at_buy",
            "`upgrades.imbued_ability_id`",
        )
    };
    // Only ARRAY JOIN the precomputed net-worth column when a net-worth bucket
    // needs it, so other buckets don't pay to read it.
    let nw_array_join = if query.bucket.needs_net_worth_at_buy() && !inline_net_worth {
        nw_col
    } else {
        ""
    };
    /*
     * `bucket=imbued_ability` joins the ability each purchase was imbued into and keeps only the
     * imbued purchases (~8% of upgrade purchases, 11 items), so only imbue items get rows. The
     * hero-led projection `item_stats_by_hero_mode_badge_v5` stores `items.imbued_ability_id`, and
     * the no-hero path reads the MATERIALIZED `upgrades.imbued_ability_id`, the same filter as
     * the other `upgrades.*` columns. Measured locally on a 3-day prod sample against the
     * `items.*` scan the bucket would otherwise need: with a buyer hero -98% CPU (the projection
     * instead of a full scan; -40% below the same hero's request without a bucket), without one
     * -69% CPU, same rows.
     */
    let (imbued_array_join, imbued_filter) = if query.bucket == BucketQuery::ImbuedAbility {
        (
            format!(",\n    {imbued_col} AS imbued_ability_id"),
            "\n    AND imbued_ability_id != 0",
        )
    } else {
        (String::new(), "")
    };
    let mut ctes = vec![];
    if packed_enemy_key {
        ctes.push(format!("{UPGRADE_IDS_SQL} AS u_ids"));
    }
    if use_items_arrays {
        ctes.push("t_upgrades AS (SELECT id FROM items WHERE type = 'upgrade')".to_owned());
    }
    if !enemy_cte.is_empty() {
        ctes.push(enemy_cte);
    }
    let with_clause = if ctes.is_empty() {
        String::new()
    } else {
        format!("WITH {}", ctes.join(",\n    "))
    };
    let scan = format!(
        "match_player
ARRAY JOIN
    {items_array_join}{nw_array_join}{imbued_array_join}
{prewhere_clause}WHERE {where_match_filters}{upgrade_filter}{imbued_filter}
    {player_filters}"
    );
    // The enemy hero bucket fans the buyer rows out over their enemy heroes. Its bucket only
    // reads `enemy_hero_id`, so the scan keeps just the measures' columns.
    let from_clause = if enemy_bucket {
        let item_key = if packed_enemy_key {
            "transform(item_id, u_ids, arrayMap(i -> toUInt8(i), arrayEnumerate(u_ids)), toUInt8(0)) AS item_pos"
        } else {
            "item_id"
        };
        format!(
            "(
    SELECT won, account_id, duration_s, {item_key}, buy_time, sold_time, enemy_hero_ids
    FROM {scan}
) AS buys
ARRAY JOIN enemy_hero_ids AS enemy_hero_id"
        )
    } else {
        scan
    };
    let (item_expr, bucket_expr, group_by) = if packed_enemy_key {
        (
            "u_ids[intDiv(item_enemy, 256)] AS item_id",
            "toUInt32(item_enemy % 256)".to_owned(),
            "toUInt16(item_pos * 256 + enemy_hero_id) AS item_enemy",
        )
    } else {
        ("item_id", bucket_expr, "item_id, bucket")
    };
    // `avgIf` over zero rows is NaN, not NULL, so `coalesce` did not catch it. Groups with no
    // sale (common for `corrupted_items=only`) then came out as JSON `null`. `ifNotFinite`
    // returns 0 like the rollup queries do (`if(sum(n_sold) = 0, 0, ...)`).
    // `players` uses `uniqCombined(14)` (the rollups use 12): plain `uniq` was ~90% of this query's CPU
    // and memory. Measured on the top production shape: -47% CPU, -95% memory, error vs
    // `uniqExact` 0.48% (`uniq`: 0.38%).
    format!(
        "
{with_clause}
SELECT
    {item_expr},
    {bucket_expr}    AS bucket,
    countIf(won)         AS wins,
    countIf(not won)     AS losses,
    wins + losses    AS matches,
    uniqCombined(14)(account_id) AS players,
    avg(buy_time) AS avg_buy_time_s,
    ifNotFinite(avgIf(sold_time, sold_time > 0), 0) AS avg_sell_time_s,
    avg((buy_time / duration_s) * 100) AS avg_buy_time_relative,
    ifNotFinite(avgIf((sold_time / duration_s) * 100, sold_time > 0), 0) AS avg_sell_time_relative,
    countIf(sold_time > 0) AS sold
FROM {from_clause}
GROUP BY {group_by}
{having_clause}
ORDER BY item_id, bucket
SETTINGS {settings_clause}
        "
    )
}

/// The enemy filter for the shapes `enemy_hero_ids` alone can't answer: the enemy heroes' net
/// worth and the buyer's lane are on the enemy rows, so those still list the enemy (match, team)
/// pairs in a CTE and semi-join the buyer rows on them. Returns the CTE and the PREWHERE term.
fn enemy_team_semi_join(
    scope_filters: &str,
    unique_ids: &[u32],
    all_match: bool,
    same_lane: bool,
    query: &ItemStatsQuery,
) -> (String, String) {
    let mut enemy_having = vec![];
    if all_match {
        enemy_having.push(format!("uniqExact(hero_id) = {}", unique_ids.len()));
    }
    if let Some(v) = query.min_enemy_networth {
        enemy_having.push(format!("min(net_worth) >= {v}"));
    }
    if let Some(v) = query.max_enemy_networth {
        enemy_having.push(format!("max(net_worth) <= {v}"));
    }
    // Without a HAVING or the lanes, the CTE only lists the enemy (match, team) pairs, and the
    // semi-join's IN set dedups them itself: the GROUP BY hashed every enemy row once more.
    // Measured on a buyer hero vs five enemy heroes over 30 days: -9% CPU, -9% memory,
    // identical rows; no significant change with a single enemy hero.
    let enemy_group_by = if enemy_having.is_empty() && !same_lane {
        String::new()
    } else if enemy_having.is_empty() {
        "\n        GROUP BY match_id, team".to_owned()
    } else {
        format!(
            "\n        GROUP BY match_id, team\n        HAVING {}",
            enemy_having.join(" AND ")
        )
    };
    let lanes_col = if same_lane {
        ",\n            groupUniqArray(assigned_lane) AS enemy_lanes"
    } else {
        ""
    };
    let cte = format!(
        "t_enemy_teams AS (
    SELECT
        match_id,
        team AS enemy_team{lanes_col}
    FROM match_player
    WHERE {scope_filters}
        AND team IN ('Team0', 'Team1')
        AND hero_id IN ({}){enemy_group_by}
)",
        id_list(unique_ids)
    );
    // A semi-join on (match, opposing team[, lane]) instead of `INNER JOIN t_enemy_teams`:
    // the join hashed every row of the window before discarding the buyer's own team,
    // while the IN set is evaluated in PREWHERE, so the item arrays are only read for
    // rows on the enemy side (measured -25% CPU, -21% memory, identical rows).
    // The (match, team) pair packs into one integer like the enemy hero bucket's roster key:
    // the buyer's `match_id * 2 + (team = 'Team0')` equals its enemy team's `match_id * 2 +
    // (team = 'Team1')`, so the set holds a UInt64 instead of a (UInt64, String) tuple built by
    // `if()` per row. Measured on no-buyer-hero 5-week windows: -6% CPU, -12% memory, identical
    // rows; no significant change on the smaller same-lane shapes.
    let semi_join = if same_lane {
        "(match_id * 2 + (team = 'Team0'), assigned_lane) IN (SELECT match_id * 2 + (enemy_team = 'Team1'), arrayJoin(enemy_lanes) FROM t_enemy_teams)"
    } else {
        "(match_id * 2 + (team = 'Team0')) IN (SELECT match_id * 2 + (enemy_team = 'Team1') FROM t_enemy_teams)"
    };
    (cte, format!("\n        AND {semi_join}"))
}

cached_ch_query! {
    fn run_query(3600) -> Vec<ItemStats>;
}

cached_ch_query! {
    /// Per-account base-table queries (~100k a day, cheap, almost never repeated). Like every
    /// `QueryCache` it shares the process-wide memory tier with all other caches; being a
    /// separate cache only gives it its own disk directory, metrics label and timeout cooldowns.
    fn run_account_query(3600) -> Vec<ItemStats>;
}

cached_ch_query! {
    /// The pre-aggregated rollup queries (`item_stats_agg_v3`, cohort and enemy rollups). Like
    /// every `QueryCache` it shares the process-wide memory tier with all other caches; being a
    /// separate cache only gives it its own disk directory, metrics label and timeout cooldowns.
    fn run_rollup_query(3600) -> Vec<ItemStats>;
}

/// Whether a failed rollup query should be retried on the base table. Not after a timeout: the
/// base table reads more than the rollup for the same request, so the retry would only time
/// out as well, after spending another full query budget on a loaded server.
pub(super) fn retry_on_base_table(e: &ChQueryError) -> bool {
    match e {
        ChQueryError::Busy(_) => true,
        ChQueryError::Clickhouse(e) => !is_query_timeout(e),
        ChQueryError::TimedOut { .. } => false,
    }
}

async fn get_item_stats(
    ch_client: &clickhouse::Client,
    mut query: ItemStatsQuery,
) -> APIResult<Arc<Vec<ItemStats>>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    if query.range_is_empty() {
        return Ok(Arc::default());
    }
    // Prefer the pre-aggregated item_stats_agg_v3 rollup for the global-meta subset of
    // parameters; fall back to the base table for everything else, and on an MV error other
    // than a timeout so a missing or rebuilding view never breaks the endpoint.
    if let Some(mv_query) = build_mv_query(&query) {
        debug!(?mv_query);
        match run_rollup_query(ch_client, &mv_query).await {
            Ok(rows) => return Ok(rows),
            Err(e) if retry_on_base_table(&e) => {
                warn!("item_stats MV query failed, falling back to base table: {e}");
            }
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(bucket_mv_query) = build_bucket_mv_query(&query) {
        debug!(?bucket_mv_query);
        match run_rollup_query(ch_client, &bucket_mv_query).await {
            Ok(rows) => return Ok(rows),
            Err(e) if retry_on_base_table(&e) => {
                warn!("item_stats bucket MV query failed, falling back to base table: {e}");
            }
            Err(e) => return Err(e.into()),
        }
    }
    if let Some(cohort_mv_query) = build_cohort_mv_query(&query) {
        debug!(?cohort_mv_query);
        match run_rollup_query(ch_client, &cohort_mv_query).await {
            Ok(rows) => return Ok(rows),
            Err(e) if retry_on_base_table(&e) => {
                warn!("item_stats cohort MV query failed, falling back to base table: {e}");
            }
            Err(e) => return Err(e.into()),
        }
    } else if matches!(query.include_item_ids.as_deref(), Some([_])) {
        // Single-item cohort shape that the rollup declined: this is the base-table
        // full-scan path responsible for the item_stats timeouts. Record why it missed.
        warn!(
            reason = cohort_mv_skip_reason(&query),
            bucket = ?query.bucket,
            "single-item item_stats cohort query not routed to rollup, using base table"
        );
    }
    // Without a buyer hero or account, the enemy hero bucket fans every row of the window out
    // six ways: only the enemy rollup can serve it, so it never falls back to the base table.
    let enemy_bucket_needs_rollup = query.bucket == BucketQuery::EnemyHero
        && query.all_hero_ids().is_empty()
        && !query.filters_accounts();
    if let Some(enemy_mv_query) = build_enemy_mv_query(&query) {
        debug!(?enemy_mv_query);
        match run_rollup_query(ch_client, &enemy_mv_query).await {
            Ok(rows) => return Ok(rows),
            Err(e) if retry_on_base_table(&e) && !enemy_bucket_needs_rollup => {
                warn!("item_stats enemy MV query failed, falling back to base table: {e}");
            }
            Err(e) => return Err(e.into()),
        }
    }
    if enemy_bucket_needs_rollup {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "bucket=enemy_hero needs hero_id/hero_ids or account_ids, unless the only other \
             filters are game_mode, match_mode, the badge range and the time range",
        ));
    }
    let base_query = build_query(&query);
    debug!(?base_query);
    if query.filters_accounts() {
        Ok(run_account_query(ch_client, &base_query).await?)
    } else {
        Ok(run_query(ch_client, &base_query).await?)
    }
}

#[utoipa::path(
    get,
    path = "/item-stats",
    params(ItemStatsQuery),
    responses(
        (status = OK, description = "Item Stats", body = [ItemStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch item stats")
    ),
    tags = ["Analytics"],
    summary = "Item Stats",
    description = super::describe("
Retrieves item statistics based on historical match data.

Results are cached for **1 hour** based on the unique combination of query parameters provided. Subsequent identical requests within this timeframe will receive the cached response.

    ")
)]
pub(crate) async fn item_stats(
    Query(mut query): Query<ItemStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    validate_item_order(query.item_order.as_deref())?;
    if query.filters_enhanced() && query.game_mode.as_deref() != Some(&[GameMode::StreetBrawl]) {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "enhanced_items=exclude/only requires game_mode=street_brawl",
        ));
    }
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    filter_protected_accounts(&state, &mut query.account_ids, query.account_id).await?;
    get_item_stats(&state.ch_client_ro, query).await.map(Json)
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::{assert_valid_sql, dump_sql};

    #[test]
    fn sql_dump() {
        dump_sql("item_stats", |q: &ItemStatsQuery| {
            [
                Some(build_query(q)),
                build_mv_query(q),
                build_cohort_mv_query(q),
                build_enemy_mv_query(q),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(
                "
",
            )
        });
        dump_sql("item_stats_bucket_mv", |q: &ItemStatsQuery| {
            build_bucket_mv_query(q).unwrap_or_default()
        });
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn item_stats_build_query_is_valid_sql(query: ItemStatsQuery) {
            assert_valid_sql(&build_query(&query));
        }

        #[test]
        fn item_stats_build_enemy_mv_query_is_valid_sql(query: ItemStatsQuery) {
            if let Some(sql) = build_enemy_mv_query(&query) {
                assert_valid_sql(&sql);
            }
        }

        #[test]
        fn item_stats_build_cohort_mv_query_is_valid_sql(query: ItemStatsQuery) {
            if let Some(sql) = build_cohort_mv_query(&query) {
                assert_valid_sql(&sql);
            }
        }

        #[test]
        fn item_stats_build_bucket_mv_query_is_valid_sql(query: ItemStatsQuery) {
            if let Some(sql) = build_bucket_mv_query(&query) {
                assert_valid_sql(&sql);
            }
        }

        #[test]
        fn item_stats_build_mv_query_is_valid_sql(query: ItemStatsQuery) {
            if let Some(sql) = build_mv_query(&query) {
                assert_valid_sql(&sql);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::v1::analytics::rollup_window::BUILT_THROUGH;
    use crate::utils::proptest_utils::{assert_parses, assert_valid_sql};

    #[test]
    fn rollup_query_keeps_players_state_out_of_the_columns_cache() {
        let sql = rollup_query("default.item_stats_agg_v3", "0", "", "item_stats_mv", 12);
        assert_valid_sql(&sql);
        assert!(sql.contains("uniqCombinedMerge(12)(players_state)"));
        assert!(sql.contains("apply_patch_parts = 0, use_columns_cache = 0"));
    }

    #[test]
    fn final_net_worth_buckets_read_the_final_net_worth_from_match_player() {
        let query = ItemStatsQuery {
            bucket: BucketQuery::FinalNetWorthBy10000,
            hero_ids: Some(vec![6]),
            ..Default::default()
        };
        let sql = build_query(&query);
        assert_valid_sql(&sql);
        assert!(
            sql.contains("toUInt32(floor((net_worth) / 10000) * 10000)    AS bucket"),
            "{sql}"
        );
        // Not the per-purchase net worth the `net_worth_by_*` buckets use.
        assert!(!sql.contains("net_worth_at_buy"));
        assert!(BucketQuery::FinalNetWorthBy10000.mv_bucket_expr().is_none());
        assert_eq!(
            serde_json::from_str::<BucketQuery>("\"final_net_worth_by_2000\"").unwrap(),
            BucketQuery::FinalNetWorthBy2000
        );
    }

    #[test]
    fn rollup_timeouts_are_not_retried_on_the_base_table() {
        let timeout = ChQueryError::from(clickhouse::error::Error::BadResponse(
            "Code: 159. DB::Exception: Timeout exceeded: elapsed 20.1 seconds, maximum: 20. \
             (TIMEOUT_EXCEEDED)"
                .to_owned(),
        ));
        assert!(!retry_on_base_table(&timeout));
        assert!(!retry_on_base_table(&ChQueryError::from(
            clickhouse::error::Error::TimedOut
        )));
        assert!(!retry_on_base_table(&ChQueryError::TimedOut {
            error: Arc::new(clickhouse::error::Error::TimedOut),
            retry_after: core::time::Duration::from_mins(10),
        }));
        let missing_table = ChQueryError::from(clickhouse::error::Error::BadResponse(
            "Code: 60. DB::Exception: Unknown table expression identifier (UNKNOWN_TABLE)"
                .to_owned(),
        ));
        assert!(retry_on_base_table(&missing_table));
    }

    /// 14:00 UTC ten days ago and 14:00 UTC two days ago: a window with mid-day bounds inside
    /// every rollup's horizon.
    fn mid_day_window() -> (i64, i64) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed();
        let today = now - now.rem_euclid(86_400);
        (
            today - 10 * 86_400 + 14 * 3600,
            today - 2 * 86_400 + 14 * 3600,
        )
    }

    #[test]
    fn rollups_read_whole_days_and_the_partial_days_from_match_player() {
        let (min, max) = mid_day_window();
        let window = ItemStatsQuery {
            min_unix_timestamp: Some(min),
            max_unix_timestamp: Some(max),
            min_average_badge: Some(50),
            ..Default::default()
        };
        let first_day = min - min.rem_euclid(86_400) + 86_400;
        let end_day = max - max.rem_euclid(86_400);
        let day_filter = format!("day >= toDate({first_day}) AND day < toDate({end_day})");
        let queries = [
            (
                build_mv_query(&ItemStatsQuery {
                    hero_ids: Some(vec![7]),
                    ..window.clone()
                }),
                "hero_id IN (7)",
            ),
            (
                build_cohort_mv_query(&ItemStatsQuery {
                    include_item_ids: Some(vec![1_548_066_885]),
                    min_average_badge: None,
                    ..window.clone()
                }),
                "has(items.item_id, 1548066885)",
            ),
            (
                build_cohort_mv_query(&ItemStatsQuery {
                    include_item_ids: Some(vec![1_548_066_885]),
                    min_average_badge: None,
                    bucket: BucketQuery::NetWorthBy2000,
                    ..window.clone()
                }),
                "bucket_net_worth",
            ),
            (
                build_enemy_mv_query(&ItemStatsQuery {
                    enemy_hero_ids: Some(vec![66]),
                    ..window.clone()
                }),
                "AND has(enemy_hero_ids, 66)\nGROUP BY",
            ),
            (
                build_bucket_mv_query(&ItemStatsQuery {
                    min_average_badge: None,
                    bucket: BucketQuery::GameTimeMin,
                    ..window.clone()
                }),
                "FROM default.item_stats_time_agg WHERE",
            ),
            (
                build_bucket_mv_query(&ItemStatsQuery {
                    min_average_badge: None,
                    bucket: BucketQuery::NetWorthBy5000,
                    ..window
                }),
                "`upgrades.net_worth_at_buy` AS net_worth_at_buy",
            ),
        ];
        for (sql, marker) in queries {
            let sql = sql.expect("routes to a rollup");
            assert_valid_sql(&sql);
            assert!(sql.contains(&day_filter), "{sql}");
            // The built days, the days the rollup lacks with the partial days, and the matches
            // ingested after their day was built: one scan, the window's days all being in the
            // newest range of days.
            assert_eq!(sql.matches("UNION ALL").count(), 2);
            assert!(sql.contains("start_time >= toDateTime(today() - 11) AND created_at > "));
            assert!(sql.contains(&format!(
                "((start_time >= {min} AND start_time <= {}) OR (start_time >= {end_day} AND start_time <= {max}) OR ",
                first_day - 1
            )));
            assert!(sql.contains("built_through > 0"));
            assert!(sql.contains("AND created_at > (SELECT "));
            assert!(sql.contains(marker), "{marker}");
        }
    }

    #[test]
    fn rollups_reach_before_their_horizon_unless_a_hero_projection_is_cheaper() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed();
        let days_back = |d: i64| now - d * 86_400;
        let horizon = i64::from(HORIZON_DAYS);
        for min_unix_timestamp in [None, Some(days_back(horizon + 200))] {
            let window = ItemStatsQuery {
                min_unix_timestamp,
                ..Default::default()
            };
            assert!(build_mv_query(&window).is_some());
            assert!(
                build_cohort_mv_query(&ItemStatsQuery {
                    include_item_ids: Some(vec![1_548_066_885]),
                    ..window.clone()
                })
                .is_some()
            );
            assert!(
                build_enemy_mv_query(&ItemStatsQuery {
                    enemy_hero_ids: Some(vec![6]),
                    ..window
                })
                .is_some()
            );
        }
        let hero = |days: i64| ItemStatsQuery {
            min_unix_timestamp: Some(days_back(days)),
            hero_ids: Some(vec![1]),
            ..Default::default()
        };
        assert!(build_mv_query(&hero(horizon + 5)).is_some());
        assert!(build_mv_query(&hero(horizon + 15)).is_none());
        assert!(
            build_mv_query(&ItemStatsQuery {
                min_unix_timestamp: None,
                ..hero(0)
            })
            .is_none()
        );
    }

    #[test]
    fn hero_less_buy_time_and_net_worth_buckets_read_the_bucket_rollups() {
        let query = ItemStatsQuery {
            bucket: BucketQuery::GameTimeMin,
            ..Default::default()
        };
        let sql = build_bucket_mv_query(&query).expect("routes to the time rollup");
        assert_valid_sql(&sql);
        assert!(sql.contains("FROM default.item_stats_time_agg WHERE"));
        assert!(sql.contains("toUInt32(floor(buy_time / 60)) AS bucket_minute"));
        assert!(sql.contains("uniqCombinedMerge(12)(players_state)"));
        // The partial days build precision-12 states too, or the merge would mix precisions.
        assert!(sql.contains("uniqCombinedState(12)(account_id)"));
        assert!(!sql.contains("uniqCombinedState(14)"));
        assert!(!sql.contains("net_worth_at_buy"));
        assert!(build_mv_query(&query).is_none());

        let net_worth = build_bucket_mv_query(&ItemStatsQuery {
            bucket: BucketQuery::NetWorthBy3000,
            ..query.clone()
        })
        .expect("routes to the net worth rollup");
        assert!(net_worth.contains("FROM default.item_stats_net_worth_agg WHERE"));
        assert!(
            net_worth.contains("toUInt32(floor((bucket_net_worth) / 3000) * 3000)    AS bucket")
        );

        let declined = [
            ItemStatsQuery {
                hero_ids: Some(vec![1]),
                ..query.clone()
            },
            ItemStatsQuery {
                min_average_badge: Some(91),
                ..query.clone()
            },
            ItemStatsQuery {
                include_item_ids: Some(vec![1_548_066_885]),
                ..query.clone()
            },
            ItemStatsQuery {
                min_bought_at_s: Some(600),
                ..query.clone()
            },
            ItemStatsQuery {
                bucket: BucketQuery::GameTimeNormalizedPercentage,
                ..query.clone()
            },
            ItemStatsQuery {
                bucket: BucketQuery::NoBucket,
                ..query
            },
        ];
        for query in &declined {
            assert!(build_bucket_mv_query(query).is_none(), "{query:?}");
        }
    }

    /// The refresh job inserts `SELECT *, built_through` from the select body, by position.
    #[test]
    fn bucket_rollup_rows_match_their_table_columns() {
        let ddl = [
            (
                ItemBucketAgg::Time,
                include_str!("../../../../../db/clickhouse/default/item_stats_time_agg.sql"),
                include_str!(
                    "../../../../../db/clickhouse/default/item_stats_time_agg_staging.sql"
                ),
            ),
            (
                ItemBucketAgg::NetWorth,
                include_str!("../../../../../db/clickhouse/default/item_stats_net_worth_agg.sql"),
                include_str!(
                    "../../../../../db/clickhouse/default/item_stats_net_worth_agg_staging.sql"
                ),
            ),
        ];
        let columns = |ddl: &str| {
            ddl.lines()
                .filter_map(|line| line.trim().strip_prefix('`')?.split_once('`'))
                .map(|(col, _)| col.to_owned())
                .collect::<Vec<_>>()
        };
        for (agg, table, staging) in ddl {
            assert!(table.starts_with(&format!("CREATE TABLE {}\n", agg.table())));
            assert!(staging.starts_with(&format!("CREATE TABLE {}\n", agg.staging())));
            assert!(table.contains("AggregateFunction(uniqCombined(12), UInt32)"));
            let expected = agg
                .rollup()
                .grain
                .iter()
                .map(|(col, _)| *col)
                .chain(ROLLUP_MEASURES.split(", "))
                .chain([BUILT_THROUGH])
                .map(str::to_owned)
                .collect::<Vec<_>>();
            assert_eq!(columns(table), expected);
            assert_eq!(columns(staging), expected);
            let body = agg.select_body("true");
            assert_parses(&body);
            for (col, expr) in agg.rollup().grain {
                assert!(body.contains(&format!("{expr} AS {col},")), "{col}");
            }
        }
    }

    #[test]
    fn rollups_decline_a_window_without_a_whole_day() {
        let (min, _) = mid_day_window();
        let window = ItemStatsQuery {
            min_unix_timestamp: Some(min),
            max_unix_timestamp: Some(min + 12 * 3600),
            ..Default::default()
        };
        assert!(build_mv_query(&window).is_none());
        assert!(
            build_cohort_mv_query(&ItemStatsQuery {
                include_item_ids: Some(vec![1]),
                ..window.clone()
            })
            .is_none()
        );
        assert!(
            build_enemy_mv_query(&ItemStatsQuery {
                enemy_hero_ids: Some(vec![66]),
                ..window.clone()
            })
            .is_none()
        );
        assert_eq!(
            cohort_mv_skip_reason(&ItemStatsQuery {
                include_item_ids: Some(vec![1]),
                ..window
            }),
            "no_whole_day"
        );
    }

    #[test]
    fn enemy_hero_filter_tests_the_rows_enemy_hero_ids_in_prewhere() {
        let sql = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![66]),
            ..Default::default()
        });
        assert_valid_sql(&sql);
        assert!(!sql.contains("INNER JOIN"));
        assert!(!sql.contains("t_enemy_teams"));
        assert!(sql.contains("PREWHERE match_mode IN ('Ranked', 'Unranked') AND 1=1 "));
        assert!(sql.contains("AND has(enemy_hero_ids, 66)\nWHERE true"));
        assert!(!sql.contains("use_index_for_in_with_subqueries"));
        let any = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![67, 66, 67]),
            ..Default::default()
        });
        assert!(any.contains("AND hasAny(enemy_hero_ids, [66, 67])\nWHERE true"));
        let all_match = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![66, 67]),
            enemy_hero_ids_all_match: Some(true),
            ..Default::default()
        });
        assert!(all_match.contains("AND hasAll(enemy_hero_ids, [66, 67])\nWHERE true"));

        // The enemy heroes' net worth and the lanes are on the enemy rows: those keep the
        // semi-join on the enemy (match, team) pairs.
        let networth = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![66, 67]),
            enemy_hero_ids_all_match: Some(true),
            min_enemy_networth: Some(10_000),
            ..Default::default()
        });
        assert_valid_sql(&networth);
        assert!(networth.contains(
            "GROUP BY match_id, team\n        HAVING uniqExact(hero_id) = 2 AND min(net_worth) >= 10000"
        ));
        assert!(networth.contains(
            "AND (match_id * 2 + (team = 'Team0')) IN (SELECT match_id * 2 + (enemy_team = 'Team1') FROM t_enemy_teams)\nWHERE true"
        ));
        assert!(networth.contains("use_index_for_in_with_subqueries = 0"));
        assert!(!networth.contains("enemy_hero_ids,"));

        let same_lane = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![66]),
            same_lane_filter: Some(true),
            ..Default::default()
        });
        assert!(same_lane.contains("GROUP BY match_id, team\n"));
        assert!(same_lane.contains(
            "(match_id * 2 + (team = 'Team0'), assigned_lane) IN (SELECT match_id * 2 + (enemy_team = 'Team1'), arrayJoin(enemy_lanes) FROM t_enemy_teams)"
        ));

        let plain = build_query(&ItemStatsQuery::default());
        assert!(!plain.contains("PREWHERE"));
        assert!(!plain.contains("use_index_for_in_with_subqueries"));
        assert!(plain.contains("\nWHERE match_mode IN ('Ranked', 'Unranked') AND 1=1 "));
    }

    #[test]
    fn hero_build_filter_declines_every_rollup() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 86_400;
        let query = ItemStatsQuery {
            min_unix_timestamp: Some(recent),
            hero_ids: Some(vec![2]),
            hero_build_id: Some(242_723),
            ..Default::default()
        };
        assert!(build_mv_query(&query).is_none());
        assert!(
            build_enemy_mv_query(&ItemStatsQuery {
                enemy_hero_ids: Some(vec![66]),
                ..query.clone()
            })
            .is_none()
        );
        let cohort = ItemStatsQuery {
            hero_ids: None,
            include_item_ids: Some(vec![1]),
            ..query.clone()
        };
        assert!(build_cohort_mv_query(&cohort).is_none());
        assert_eq!(cohort_mv_skip_reason(&cohort), "hero_build");
        let sql = build_query(&query);
        assert!(sql.contains("hero_build_id = 242723"));
        assert_valid_sql(&sql);
        if std::env::var_os("PRINT_ITEM_STATS_SQL").is_some() {
            println!("{sql}");
        }
    }

    #[test]
    fn ability_order_filter_declines_every_rollup() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 86_400;
        let query = ItemStatsQuery {
            min_unix_timestamp: Some(recent),
            ability_order_prefix: Some(vec![1_999_680_326]),
            ..Default::default()
        };
        assert!(build_mv_query(&query).is_none());
        assert!(
            build_enemy_mv_query(&ItemStatsQuery {
                enemy_hero_ids: Some(vec![66]),
                ..query.clone()
            })
            .is_none()
        );
        let cohort = ItemStatsQuery {
            include_item_ids: Some(vec![1]),
            ..query.clone()
        };
        assert!(build_cohort_mv_query(&cohort).is_none());
        assert_eq!(cohort_mv_skip_reason(&cohort), "ability_order");
        assert!(build_query(&query).contains("arraySlice(abilities, 1, 1) = [1999680326]"));

        let unlock = ItemStatsQuery {
            ability_order_prefix: None,
            ability_unlock_order_prefix: Some(vec![1_999_680_326]),
            ..query
        };
        assert!(build_mv_query(&unlock).is_none());
        assert!(
            build_cohort_mv_query(&ItemStatsQuery {
                include_item_ids: Some(vec![1]),
                ..unlock.clone()
            })
            .is_none()
        );
        assert!(
            build_query(&unlock)
                .contains("arraySlice(arrayDistinct(abilities), 1, 1) = [1999680326]")
        );
    }

    #[test]
    fn enemy_hero_bucket_fans_buyers_out_over_their_enemy_hero_ids() {
        let query = ItemStatsQuery {
            hero_ids: Some(vec![6]),
            bucket: BucketQuery::EnemyHero,
            min_unix_timestamp: Some(1_790_899_200),
            ..Default::default()
        };
        assert!(build_enemy_mv_query(&query).is_none());
        let sql = build_query(&query);
        assert_valid_sql(&sql);
        assert!(!sql.contains("t_enemy_rosters"));
        assert!(!sql.contains("JOIN t_"));
        assert!(sql.contains(
            "arrayEnumerate(u_ids)), toUInt8(0)) AS item_pos, buy_time, sold_time, enemy_hero_ids\n"
        ));
        assert!(sql.contains(") AS buys\nARRAY JOIN enemy_hero_ids AS enemy_hero_id"));
        assert!(sql.contains("AND hero_id IN (6)"));
        // One `UInt16` key per (item position, enemy hero), decoded after the aggregation.
        assert!(sql.contains("u_ids[intDiv(item_enemy, 256)] AS item_id"));
        assert!(sql.contains("toUInt32(item_enemy % 256)    AS bucket"));
        assert!(sql.contains("GROUP BY toUInt16(item_pos * 256 + enemy_hero_id) AS item_enemy"));
        // The hero-led projection serves the buyer scan.
        assert!(!sql.contains("optimize_use_projections = 0"));

        // An enemy filter is a PREWHERE test on the same column; the fan-out still lists the
        // whole enemy team.
        let filtered = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![50]),
            ..query.clone()
        });
        assert_valid_sql(&filtered);
        assert!(filtered.contains("AND has(enemy_hero_ids, 50)\nWHERE true"));
        assert!(filtered.contains("ARRAY JOIN enemy_hero_ids AS enemy_hero_id"));

        let by_account = build_query(&ItemStatsQuery {
            hero_ids: None,
            account_ids: Some(vec![12]),
            ..query
        });
        assert_valid_sql(&by_account);
        assert!(by_account.contains("account_id IN (12)"));
        assert!(by_account.contains("ARRAY JOIN enemy_hero_ids AS enemy_hero_id"));
        // No `t_upgrades` filter here, so an item may lack a position: the plain key stays.
        assert!(by_account.contains("GROUP BY item_id, bucket"));
        assert!(!by_account.contains("u_ids"));
    }

    #[test]
    fn enemy_hero_bucket_without_buyer_filter_reads_the_enemy_rollup() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 30 * 86_400;
        let query = ItemStatsQuery {
            bucket: BucketQuery::EnemyHero,
            min_unix_timestamp: Some(recent),
            min_average_badge: Some(91),
            ..Default::default()
        };
        let sql = build_enemy_mv_query(&query).unwrap();
        assert_valid_sql(&sql);
        assert!(sql.contains("FROM default.item_enemy_stats_agg_v2 "));
        assert!(sql.contains("toUInt32(enemy_hero_id)"));
        assert!(!sql.contains("enemy_hero_id = "));
        assert!(!sql.contains("HAVING has(enemy_hero_ids"));
        assert!(build_mv_query(&query).is_none());
        assert!(build_cohort_mv_query(&query).is_none());

        // With an enemy filter the bucket needs the filtered matches' whole enemy team.
        assert!(
            build_enemy_mv_query(&ItemStatsQuery {
                enemy_hero_ids: Some(vec![6]),
                ..query
            })
            .is_none()
        );
    }

    #[test]
    fn avg_badge_bucket_reads_the_rollups_that_keep_the_badge() {
        assert_eq!(
            serde_json::from_str::<BucketQuery>("\"avg_badge\"").unwrap(),
            BucketQuery::AvgBadge
        );
        assert_eq!(BucketQuery::AvgBadge.to_string(), "avg_badge");

        let (min, max) = mid_day_window();
        let query = ItemStatsQuery {
            bucket: BucketQuery::AvgBadge,
            min_unix_timestamp: Some(min),
            max_unix_timestamp: Some(max),
            ..Default::default()
        };
        let hero = ItemStatsQuery {
            hero_ids: Some(vec![7]),
            ..query.clone()
        };
        let enemy = ItemStatsQuery {
            enemy_hero_ids: Some(vec![6]),
            ..query.clone()
        };
        for (sql, table) in [
            (build_mv_query(&query), "default.item_stats_agg_v3"),
            (build_mv_query(&hero), "default.item_stats_agg_v3"),
            (
                build_enemy_mv_query(&enemy),
                "default.item_enemy_stats_agg_v2",
            ),
        ] {
            let sql = sql.expect("routes to a rollup");
            assert_valid_sql(&sql);
            assert!(sql.contains(&format!("FROM {table} WHERE")), "{sql}");
            // Unknown badges are stored as 65535 and come out as 0, like the base query's.
            assert!(
                sql.contains(
                    "toUInt32(if(greatest_badge = 65535, 0, greatest_badge))    AS bucket"
                )
            );
            // The rows read from `match_player` carry the bucket's column too.
            assert!(sql.contains("ifNull(average_badge, 65535) AS greatest_badge"));
        }

        // The cohort and buy-time/net-worth rollups have no badge.
        let cohort = ItemStatsQuery {
            include_item_ids: Some(vec![1_548_066_885]),
            ..query.clone()
        };
        assert!(build_mv_query(&cohort).is_none());
        assert!(build_cohort_mv_query(&cohort).is_none());
        assert_eq!(cohort_mv_skip_reason(&cohort), "bucket");
        assert!(build_bucket_mv_query(&query).is_none());

        for query in [&query, &hero, &enemy, &cohort] {
            let sql = build_query(query);
            assert_valid_sql(&sql);
            assert!(
                sql.contains("toUInt32(assumeNotNull(coalesce(average_badge, 0)))    AS bucket")
            );
        }
    }

    #[test]
    fn enemy_mv_serves_only_the_single_enemy_hero_shape() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 30 * 86_400;
        let servable = ItemStatsQuery {
            enemy_hero_ids: Some(vec![6]),
            min_unix_timestamp: Some(recent),
            min_average_badge: Some(91),
            ..Default::default()
        };
        let sql = build_enemy_mv_query(&servable).unwrap();
        assert_valid_sql(&sql);
        assert!(sql.contains("FROM default.item_enemy_stats_agg_v2 "));
        assert!(sql.contains("enemy_hero_id = 6"));
        assert!(sql.contains("least_badge >= 91"));

        let declined = [
            ItemStatsQuery {
                enemy_hero_ids: Some(vec![6, 7]),
                ..servable.clone()
            },
            ItemStatsQuery {
                hero_ids: Some(vec![1]),
                ..servable.clone()
            },
            ItemStatsQuery {
                same_lane_filter: Some(true),
                ..servable.clone()
            },
            ItemStatsQuery {
                min_enemy_networth: Some(1),
                ..servable.clone()
            },
            ItemStatsQuery {
                bucket: BucketQuery::Hero,
                ..servable.clone()
            },
            ItemStatsQuery {
                enemy_hero_ids: None,
                ..servable
            },
        ];
        for query in &declined {
            assert!(build_enemy_mv_query(query).is_none(), "{query:?}");
        }
    }

    #[test]
    fn corrupted_items_are_excluded_by_default() {
        // No hero: the materialized upgrades.* arrays already drop corrupted purchases.
        let plain = build_query(&ItemStatsQuery::default());
        assert!(plain.contains("`upgrades.item_id`      AS item_id"));
        assert!(!plain.contains("upgrade_info"));
        assert!(!plain.contains("t_upgrades"));
        assert!(plain.contains("optimize_use_projections = 0"));

        // Hero: items.* (projection-served) plus the upgrade_info bit filter.
        let hero = build_query(&ItemStatsQuery {
            hero_ids: Some(vec![7]),
            ..Default::default()
        });
        assert_valid_sql(&hero);
        assert!(hero.contains("items.item_id      AS item_id"));
        assert!(hero.contains(",\n    items.upgrade_info AS upgrade_info"));
        assert!(hero.contains(
            "AND item_id IN t_upgrades AND buy_time > 0 AND bitAnd(upgrade_info, 8388608) = 0"
        ));
        assert!(!hero.contains("optimize_use_projections"));
    }

    #[test]
    fn hero_net_worth_buckets_compute_net_worth_so_the_hero_projection_applies() {
        let hero = build_query(&ItemStatsQuery {
            hero_ids: Some(vec![7]),
            bucket: BucketQuery::NetWorthBy2000,
            ..Default::default()
        });
        assert_valid_sql(&hero);
        assert!(hero.contains(&format!(
            "toUInt32(floor(({NET_WORTH_AT_BUY_INLINE_EXPR}) / 2000) * 2000)"
        )));
        assert!(!hero.contains("net_worth_at_buy"));
        assert!(!hero.contains("optimize_use_projections"));

        // No hero filter: the base table, where the precomputed column is cheaper.
        let no_hero = build_query(&ItemStatsQuery {
            bucket: BucketQuery::NetWorthBy2000,
            ..Default::default()
        });
        assert!(no_hero.contains("`upgrades.net_worth_at_buy` AS net_worth_at_buy"));
        assert!(!no_hero.contains("stats.net_worth"));

        // Account filter: the match_id prefilter can put it on the base table too.
        let account = build_query(&ItemStatsQuery {
            hero_ids: Some(vec![7]),
            account_ids: Some(vec![1]),
            bucket: BucketQuery::NetWorthBy2000,
            ..Default::default()
        });
        assert!(account.contains("`items.net_worth_at_buy` AS net_worth_at_buy"));
        assert!(!account.contains("stats.net_worth"));
    }

    #[test]
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    fn include_corrupted_items_reads_raw_items_without_the_bit_filter() {
        for hero_ids in [None, Some(vec![7])] {
            let has_hero = hero_ids.is_some();
            let sql = build_query(&ItemStatsQuery {
                hero_ids,
                include_corrupted_items: Some(true),
                bucket: BucketQuery::NetWorthBy1000,
                ..Default::default()
            });
            assert_valid_sql(&sql);
            assert!(
                sql.contains("WITH t_upgrades AS (SELECT id FROM items WHERE type = 'upgrade')")
            );
            assert!(sql.contains("items.item_id      AS item_id"));
            assert_eq!(
                sql.contains("`items.net_worth_at_buy` AS net_worth_at_buy"),
                !has_hero
            );
            assert!(sql.contains("AND item_id IN t_upgrades AND buy_time > 0\n"));
            assert!(!sql.contains("upgrades.item_id"));
            assert!(!sql.contains("upgrade_info"));
            assert_eq!(sql.contains("optimize_use_projections = 0"), !has_hero);
        }
        // Enemy filter without a buyer hero: a plain one reads the base table (its column test
        // has nothing for the hero-led projection to prune on), so projections go off. One
        // that needs the enemy-team CTE keeps them for the CTE's `hero_id IN` scan while the
        // default main scan reads upgrades.* (projection-ineligible); the opt-in one reads
        // items.*, so projections go off.
        assert!(
            build_query(&ItemStatsQuery {
                enemy_hero_ids: Some(vec![6]),
                ..Default::default()
            })
            .contains("optimize_use_projections = 0")
        );
        let enemy = ItemStatsQuery {
            enemy_hero_ids: Some(vec![6]),
            same_lane_filter: Some(true),
            ..Default::default()
        };
        assert!(!build_query(&enemy).contains("optimize_use_projections"));
        assert!(
            build_query(&ItemStatsQuery {
                include_corrupted_items: Some(true),
                ..enemy
            })
            .contains("optimize_use_projections = 0")
        );
        // `false` is the same as unset.
        assert_eq!(
            build_query(&ItemStatsQuery {
                include_corrupted_items: Some(false),
                ..Default::default()
            }),
            build_query(&ItemStatsQuery::default())
        );
    }

    #[test]
    fn imbued_ability_bucket_reads_only_imbued_purchases_off_the_rollups() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 30 * 86_400;
        let query = ItemStatsQuery {
            bucket: BucketQuery::ImbuedAbility,
            min_unix_timestamp: Some(recent),
            ..Default::default()
        };
        assert!(build_mv_query(&query).is_none());
        assert!(build_bucket_mv_query(&query).is_none());
        let cohort = ItemStatsQuery {
            include_item_ids: Some(vec![1]),
            ..query.clone()
        };
        assert!(build_cohort_mv_query(&cohort).is_none());
        assert_eq!(cohort_mv_skip_reason(&cohort), "bucket");
        let enemy = ItemStatsQuery {
            enemy_hero_ids: Some(vec![6]),
            ..query.clone()
        };
        assert!(build_enemy_mv_query(&enemy).is_none());

        // Without a buyer hero: the materialized `upgrades.*` arrays, base table.
        let sql = build_query(&query);
        assert_valid_sql(&sql);
        assert!(sql.contains(",\n    `upgrades.imbued_ability_id` AS imbued_ability_id\n"));
        assert!(sql.contains("\n    AND imbued_ability_id != 0\n"));
        assert!(sql.contains("toUInt32(imbued_ability_id)    AS bucket"));
        assert!(!sql.contains("items.imbued_ability_id"));
        assert!(sql.contains("optimize_use_projections = 0"));

        // With a buyer hero: `items.*`, which the hero-led projection stores.
        let hero = build_query(&ItemStatsQuery {
            hero_ids: Some(vec![20]),
            ..query.clone()
        });
        assert_valid_sql(&hero);
        assert!(hero.contains(",\n    items.imbued_ability_id AS imbued_ability_id\n"));
        assert!(hero.contains("AND item_id IN t_upgrades AND buy_time > 0"));
        assert!(hero.contains("\n    AND imbued_ability_id != 0\n"));
        assert!(!hero.contains("upgrades.imbued_ability_id"));
        assert!(!hero.contains("optimize_use_projections = 0"));

        // An enemy filter moves the match filters to PREWHERE; the imbue filter stays in WHERE.
        let hero_enemy = build_query(&ItemStatsQuery {
            hero_ids: Some(vec![20]),
            enemy_hero_ids: Some(vec![6]),
            ..query
        });
        assert_valid_sql(&hero_enemy);
        assert!(hero_enemy.contains("WHERE true\n    AND item_id IN t_upgrades"));
        assert!(hero_enemy.contains("\n    AND imbued_ability_id != 0\n"));

        // Other buckets don't read the column.
        let plain = build_query(&ItemStatsQuery {
            bucket: BucketQuery::NoBucket,
            hero_ids: Some(vec![20]),
            ..Default::default()
        });
        assert!(!plain.contains("imbued_ability_id"));
    }

    #[test]
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    fn include_corrupted_items_declines_every_rollup() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 86_400;
        let query = ItemStatsQuery {
            min_unix_timestamp: Some(recent),
            ..Default::default()
        };
        let enemy = ItemStatsQuery {
            enemy_hero_ids: Some(vec![6]),
            ..query.clone()
        };
        let cohort = ItemStatsQuery {
            include_item_ids: Some(vec![1]),
            ..query.clone()
        };
        assert!(build_mv_query(&query).is_some());
        assert!(build_enemy_mv_query(&enemy).is_some());
        assert!(build_cohort_mv_query(&cohort).is_some());

        let with_corrupted = |q: &ItemStatsQuery| ItemStatsQuery {
            include_corrupted_items: Some(true),
            ..q.clone()
        };
        assert!(build_mv_query(&with_corrupted(&query)).is_none());
        assert!(build_enemy_mv_query(&with_corrupted(&enemy)).is_none());
        assert!(build_cohort_mv_query(&with_corrupted(&cohort)).is_none());
        assert_eq!(
            cohort_mv_skip_reason(&with_corrupted(&cohort)),
            "include_corrupted"
        );
    }

    #[test]
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    fn corrupted_items_param_aliases_the_legacy_flag() {
        let with = |corrupted_items, include_corrupted_items| {
            build_query(&ItemStatsQuery {
                corrupted_items,
                include_corrupted_items,
                ..Default::default()
            })
        };
        let default = build_query(&ItemStatsQuery::default());
        assert_eq!(with(Some(CorruptedItemsFilter::Exclude), None), default);
        assert_eq!(with(None, Some(false)), default);
        assert_eq!(
            with(Some(CorruptedItemsFilter::Include), None),
            with(None, Some(true))
        );
        // The explicit param wins over the deprecated flag.
        assert_eq!(
            with(Some(CorruptedItemsFilter::Exclude), Some(true)),
            default
        );
        assert_eq!(
            with(Some(CorruptedItemsFilter::Only), Some(true)),
            with(Some(CorruptedItemsFilter::Only), None)
        );
    }

    #[test]
    fn only_corrupted_items_filters_on_the_corruption_bit() {
        for hero_ids in [None, Some(vec![7])] {
            let has_hero = hero_ids.is_some();
            let sql = build_query(&ItemStatsQuery {
                hero_ids,
                corrupted_items: Some(CorruptedItemsFilter::Only),
                bucket: BucketQuery::NetWorthBy1000,
                ..Default::default()
            });
            assert_valid_sql(&sql);
            assert!(sql.contains("items.item_id      AS item_id"));
            assert!(sql.contains(",\n    items.upgrade_info AS upgrade_info"));
            assert_eq!(
                sql.contains("`items.net_worth_at_buy` AS net_worth_at_buy"),
                !has_hero
            );
            assert!(sql.contains(
                "AND item_id IN t_upgrades AND buy_time > 0 AND bitAnd(upgrade_info, 8388608) != 0\n"
            ));
            assert!(
                sql.contains(" AND arrayExists(u -> bitAnd(u, 8388608) != 0, items.upgrade_info)")
            );
            assert!(!sql.contains("upgrades.item_id"));
            assert!(
                !sql.contains("8388608) = 0"),
                "no not-corrupted filter: {sql}"
            );
            // Hero-filtered: the v2 projection (partition-pruned by the match_id floor).
            assert_eq!(sql.contains("optimize_use_projections = 0"), !has_hero);
        }
        // Enemy shape: the row prefilter goes into the explicit PREWHERE.
        let enemy = build_query(&ItemStatsQuery {
            enemy_hero_ids: Some(vec![6]),
            corrupted_items: Some(CorruptedItemsFilter::Only),
            ..Default::default()
        });
        assert_valid_sql(&enemy);
        let prewhere = enemy.split("PREWHERE").nth(1).unwrap();
        let prewhere = prewhere.split("\nWHERE").next().unwrap();
        assert!(prewhere.contains("arrayExists(u -> bitAnd(u, 8388608) != 0, items.upgrade_info)"));
        assert!(enemy.contains("optimize_use_projections = 0"));
    }

    #[test]
    fn enhanced_items_filter_on_the_enhanced_bit() {
        let floor = format!(
            "start_time >= {ENHANCED_ITEMS_MIN_UNIX_TIMESTAMP} AND match_id >= {ENHANCED_ITEMS_MIN_MATCH_ID}"
        );
        for (filter, bit_filter) in [
            (
                EnhancedItemsFilter::Exclude,
                "bitAnd(upgrade_info, 131072) = 0",
            ),
            (
                EnhancedItemsFilter::Only,
                "bitAnd(upgrade_info, 131072) != 0",
            ),
        ] {
            for hero_ids in [None, Some(vec![7])] {
                let has_hero = hero_ids.is_some();
                let query = ItemStatsQuery {
                    hero_ids,
                    game_mode: Some(vec![GameMode::StreetBrawl]),
                    enhanced_items: filter,
                    ..Default::default()
                };
                let sql = build_query(&query);
                assert_valid_sql(&sql);
                assert!(sql.contains("items.item_id      AS item_id"));
                assert!(sql.contains(",\n    items.upgrade_info AS upgrade_info"));
                // Corrupted purchases stay excluded by default.
                assert!(sql.contains(&format!(
                    "AND item_id IN t_upgrades AND buy_time > 0 AND bitAnd(upgrade_info, 8388608) = 0 AND {bit_filter}\n"
                )));
                assert!(sql.contains(&floor), "{sql}");
                assert_eq!(
                    sql.contains("arrayExists(u -> bitAnd(u, 131072) != 0, items.upgrade_info)"),
                    filter == EnhancedItemsFilter::Only
                );
                assert_eq!(sql.contains("optimize_use_projections = 0"), !has_hero);
                assert!(build_mv_query(&query).is_none());
            }
        }
        // `include` (the default) leaves the query untouched.
        assert!(!build_query(&ItemStatsQuery::default()).contains("131072"));
    }

    #[test]
    fn enhanced_items_combine_with_corrupted_items() {
        let sql = build_query(&ItemStatsQuery {
            game_mode: Some(vec![GameMode::StreetBrawl]),
            corrupted_items: Some(CorruptedItemsFilter::Only),
            enhanced_items: EnhancedItemsFilter::Exclude,
            ..Default::default()
        });
        assert_valid_sql(&sql);
        assert!(sql.contains(
            "AND bitAnd(upgrade_info, 8388608) != 0 AND bitAnd(upgrade_info, 131072) = 0\n"
        ));
        // The later (corrupted) floor wins.
        assert!(sql.contains(&format!("match_id >= {CORRUPTED_ITEMS_MIN_MATCH_ID}")));
        assert!(!sql.contains(&format!("match_id >= {ENHANCED_ITEMS_MIN_MATCH_ID}")));
    }

    #[test]
    fn enhanced_items_before_the_bit_is_recorded_is_empty() {
        let query = |max_match_id| ItemStatsQuery {
            game_mode: Some(vec![GameMode::StreetBrawl]),
            enhanced_items: EnhancedItemsFilter::Only,
            max_match_id,
            ..Default::default()
        };
        assert!(query(Some(ENHANCED_ITEMS_MIN_MATCH_ID - 1)).range_is_empty());
        assert!(!query(Some(ENHANCED_ITEMS_MIN_MATCH_ID)).range_is_empty());
        assert!(!query(None).range_is_empty());
    }

    #[test]
    fn only_corrupted_items_clamps_the_window_to_the_patch() {
        let floor = format!(
            "start_time >= {CORRUPTED_ITEMS_MIN_UNIX_TIMESTAMP} AND match_id >= {CORRUPTED_ITEMS_MIN_MATCH_ID}"
        );
        let only = |min_unix_timestamp, min_match_id| {
            build_query(&ItemStatsQuery {
                corrupted_items: Some(CorruptedItemsFilter::Only),
                min_unix_timestamp,
                min_match_id,
                ..Default::default()
            })
        };
        // Old or missing lower bounds are raised to the patch, so they share one SQL string
        // (and one cache entry).
        let unbounded = only(None, None);
        assert!(unbounded.contains(&floor), "{unbounded}");
        assert_eq!(only(Some(1_700_000_000), Some(1)), unbounded);
        // Tighter bounds are kept.
        let later = only(Some(1_790_800_000), Some(108_600_000));
        assert!(later.contains("start_time >= 1790800000 AND match_id >= 108600000"));
        // The enemy CTE is bounded too.
        let enemy = build_query(&ItemStatsQuery {
            corrupted_items: Some(CorruptedItemsFilter::Only),
            enemy_hero_ids: Some(vec![6]),
            same_lane_filter: Some(true),
            min_unix_timestamp: Some(1_700_000_000),
            ..Default::default()
        });
        assert_eq!(enemy.matches(&floor).count(), 2, "{enemy}");
        // Other modes keep the requested window.
        let exclude = build_query(&ItemStatsQuery {
            min_unix_timestamp: Some(1_700_000_000),
            ..Default::default()
        });
        assert!(exclude.contains("start_time >= 1700000000"));
        assert!(!exclude.contains("match_id >="));
    }

    #[test]
    fn only_corrupted_items_before_the_patch_is_empty() {
        let only = |max_unix_timestamp, max_match_id| ItemStatsQuery {
            corrupted_items: Some(CorruptedItemsFilter::Only),
            max_unix_timestamp,
            max_match_id,
            ..Default::default()
        };
        assert!(only(Some(CORRUPTED_ITEMS_MIN_UNIX_TIMESTAMP - 1), None).range_is_empty());
        assert!(only(None, Some(CORRUPTED_ITEMS_MIN_MATCH_ID - 1)).range_is_empty());
        assert!(!only(None, None).range_is_empty());
        assert!(!only(Some(CORRUPTED_ITEMS_MIN_UNIX_TIMESTAMP), None).range_is_empty());
        // Only `only` short-circuits.
        assert!(
            !ItemStatsQuery {
                corrupted_items: Some(CorruptedItemsFilter::Include),
                ..only(Some(1), None)
            }
            .range_is_empty()
        );
    }

    #[test]
    fn only_corrupted_items_declines_every_rollup() {
        let recent = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - 86_400;
        let only = ItemStatsQuery {
            min_unix_timestamp: Some(recent),
            corrupted_items: Some(CorruptedItemsFilter::Only),
            ..Default::default()
        };
        assert!(build_mv_query(&only).is_none());
        assert!(
            build_enemy_mv_query(&ItemStatsQuery {
                enemy_hero_ids: Some(vec![6]),
                ..only.clone()
            })
            .is_none()
        );
        let cohort = ItemStatsQuery {
            include_item_ids: Some(vec![1]),
            ..only
        };
        assert!(build_cohort_mv_query(&cohort).is_none());
        assert_eq!(cohort_mv_skip_reason(&cohort), "only_corrupted");
    }

    #[test]
    fn corrupted_items_param_deserializes() {
        let try_parse = |qs: &str| {
            let uri: axum::http::Uri = format!("/item-stats?{qs}").parse().unwrap();
            Query::<ItemStatsQuery>::try_from_uri(&uri).map(|Query(q)| q)
        };
        let parse = |qs: &str| try_parse(qs).unwrap();
        for (qs, expected) in [
            ("", CorruptedItemsFilter::Exclude),
            ("corrupted_items=exclude", CorruptedItemsFilter::Exclude),
            ("corrupted_items=include", CorruptedItemsFilter::Include),
            ("corrupted_items=only", CorruptedItemsFilter::Only),
            (
                "include_corrupted_items=true",
                CorruptedItemsFilter::Include,
            ),
            (
                "include_corrupted_items=false",
                CorruptedItemsFilter::Exclude,
            ),
            (
                "include_corrupted_items=true&corrupted_items=only",
                CorruptedItemsFilter::Only,
            ),
        ] {
            assert_eq!(parse(qs).corrupted_items(), expected, "{qs}");
        }
        try_parse("corrupted_items=maybe").unwrap_err();
    }

    #[test]
    fn item_order_predicate_is_noop_for_short_chains() {
        assert!(item_order_predicate(&[], false).is_none());
        assert!(item_order_predicate(&[5], false).is_none());
    }

    #[test]
    fn item_order_predicate_pair_is_conditional() {
        // A build missing either item must pass, so the clause is OR-guarded on
        // presence — never a bare `has(a) AND has(b) AND ...` presence requirement.
        let pred = item_order_predicate(&[1, 2], false).unwrap();
        assert_eq!(
            pred,
            "(NOT has(items.item_id, 1) OR NOT has(items.item_id, 2) OR \
             arrayElement(items.game_time_s, indexOf(items.item_id, 1)) <= \
             arrayElement(items.game_time_s, indexOf(items.item_id, 2)))"
        );
        assert!(!pred.contains(" AND "));
    }

    #[test]
    fn item_order_predicate_chain_and_adjacent_pairs() {
        let pred = item_order_predicate(&[1, 2, 3], false).unwrap();
        // Two adjacent pairs (1,2) and (2,3), AND-joined into one clause.
        assert_eq!(pred.matches(" AND ").count(), 1);
        for id in [1, 2, 3] {
            assert!(pred.contains(&format!("indexOf(items.item_id, {id})")));
        }
    }

    #[test]
    fn item_order_predicate_emits_valid_sql() {
        for from_upgrades in [false, true] {
            let pred = item_order_predicate(&[1, 2, 3], from_upgrades).unwrap();
            assert_parses(&format!("SELECT * FROM match_player WHERE {pred}"));
        }
    }

    #[test]
    fn item_filters_read_upgrades_only_off_the_projection() {
        let query = ItemStatsQuery {
            min_unix_timestamp: Some(1_790_035_200),
            include_item_ids: Some(vec![1]),
            exclude_item_ids: Some(vec![2]),
            item_order: Some(vec![vec![1, 3]]),
            ..Default::default()
        };
        let sql = build_query(&query);
        assert!(sql.contains("has(upgrades.item_id, 1)"));
        assert!(sql.contains("not if(dictHas('default.upgrade_items_dict', toUInt64(2))"));
        assert!(sql.contains("indexOf(upgrades.item_id, 3)"));
        assert!(!sql.contains("hasAll(items.item_id"));
        assert_valid_sql(&sql);

        // The hero-filtered scan is served by a projection without `upgrades.*`.
        let sql = build_query(&ItemStatsQuery {
            hero_ids: Some(vec![15]),
            ..query
        });
        assert!(sql.contains("hasAll(items.item_id, [1])"));
        assert!(!sql.contains("upgrades.item_id"));
        assert_valid_sql(&sql);
    }

    #[test]
    fn validate_item_order_accepts_valid() {
        validate_item_order(None).unwrap();
        validate_item_order(Some(&[vec![1, 2]])).unwrap();
        validate_item_order(Some(&[vec![1, 2, 3], vec![4, 5]])).unwrap();
    }

    #[test]
    fn validate_item_order_rejects_degenerate() {
        assert!(validate_item_order(Some(&[vec![1]])).is_err()); // too short
        assert!(validate_item_order(Some(&[vec![]])).is_err()); // empty
        assert!(validate_item_order(Some(&[vec![7, 7]])).is_err()); // all identical
    }

    #[test]
    fn validate_item_order_rejects_oversized() {
        let too_long: Vec<u32> = (0..=u32::try_from(MAX_ITEM_ORDER_LEN).unwrap() + 1).collect();
        assert!(validate_item_order(Some(&[too_long])).is_err());
        let too_many: Vec<Vec<u32>> = (0..=MAX_ITEM_ORDER_CHAINS).map(|_| vec![1, 2]).collect();
        assert!(validate_item_order(Some(&too_many)).is_err());
    }
}
