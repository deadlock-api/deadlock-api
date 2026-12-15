use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use cached::macros::once;
use clickhouse::Row;
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use tracing::{debug, warn};
use utoipa::{IntoParams, ToSchema};

use super::common_filters::{
    MatchScope, PlayerFilters, account_match_prefilter, default_min_matches_u32,
    filter_protected_accounts, is_non_empty, join_filters, not_corrupted_sql, round_timestamps,
};
use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::routes::v1::analytics::ROLLUP_STATE_SETTINGS;
use crate::services::ch_cost::TrackedQuery as _;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{comma_separated_deserialize_option, default_last_month_timestamp};
use crate::utils::sql::{and_all, cached_ch_query, impl_match_info};

pub(crate) mod agg;
mod locked;

fn default_phase_interval_s() -> Option<u32> {
    600.into()
}

fn default_phase_count() -> Option<u8> {
    4.into()
}

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(super) struct ItemFlowStatsQuery {
    /// Deprecated/unused. `normal` mode uses fixed phase boundaries (0-9m, 9-20m, 20-30m, 30m+)
    /// aligned to the stats time-series; `street_brawl` columns are rounds.
    #[serde(default = "default_phase_interval_s")]
    #[param(minimum = 1, default = 600)]
    phase_interval_s: Option<u32>,
    /// Number of round columns when filtering to `street_brawl` alone. Other selections use
    /// fixed time phases so purchases from different modes share the same columns. **Default:** 4.
    #[serde(default = "default_phase_count")]
    #[param(minimum = 2, maximum = 12, default = 4)]
    phase_count: Option<u8>,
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
    /// The minimum number of matches for a node or edge to be included in the response.
    #[serde(default = "default_min_matches_u32")]
    #[param(minimum = 1, default = 20)]
    min_matches: Option<u32>,
    /// Comma separated list of account ids to include
    #[param(inline, min_items = 1, max_items = 1_000)]
    #[serde(default, deserialize_with = "steam_id::de::account_ids_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    account_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to include (only players who have purchased these items). See more: <https://api.deadlock-api.com/v1/assets/items>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    include_item_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to exclude (only players who have not purchased these items). See more: <https://api.deadlock-api.com/v1/assets/items>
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
    /// Comma separated list of item ids forming a "locked" build path. Pairs positionally with
    /// `locked_columns`: the i-th item must have been bought in the i-th `locked_columns` stage.
    /// See more: <https://api.deadlock-api.com/v1/assets/items>
    // Order matters, and repeated keys reach the API reordered: clients must send one `a,b` value.
    #[param(explode = false)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    locked_item_ids: Option<Vec<u32>>,
    /// Comma separated 0-based stage column indices for each `locked_item_ids` entry (time phase for
    /// `normal`, round for `street_brawl`). Must have the same length as `locked_item_ids`.
    // Order matters, and repeated keys reach the API reordered: clients must send one `a,b` value.
    #[param(explode = false)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    locked_columns: Option<Vec<u32>>,
}

impl_match_info!(ItemFlowStatsQuery);

/// Population-level totals for the (optionally locked) build path.
#[derive(Debug, Clone, Default, Row, Serialize, Deserialize, ToSchema)]
pub struct ItemFlowSummary {
    pub wins: u64,
    pub losses: u64,
    pub matches: u64,
    pub players: u64,
    pub total_kills: u64,
    pub total_deaths: u64,
    pub total_assists: u64,
    /// Average final net worth of the population.
    pub avg_net_worth: f64,
    /// Average match duration (seconds) of the population.
    pub avg_duration_s: f64,
}

/// A single item, aggregated within one column of the flow graph.
#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct ItemFlowNode {
    /// The phase column (0-based) the item was bought in.
    pub column: u8,
    /// See more: <https://api.deadlock-api.com/v1/assets/items>
    pub item_id: u32,
    pub wins: u64,
    pub losses: u64,
    pub matches: u64,
    pub players: u64,
    pub total_kills: u64,
    pub total_deaths: u64,
    pub total_assists: u64,
    /// Win rate standardized to the stage's net-worth-at-buy distribution, removing the
    /// "richer buyers win more" confound. See the endpoint description.
    pub adjusted_win_rate: f64,
    /// Average net worth of buyers at the moment they bought this item (confound visibility).
    pub avg_net_worth_at_buy: f64,
}

/// A transition between an item in one column and an item in the next column,
/// counted across players who purchased both.
#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct ItemFlowEdge {
    /// The column of the source item.
    pub from_column: u8,
    pub from_item_id: u32,
    pub to_item_id: u32,
    pub wins: u64,
    pub losses: u64,
    pub matches: u64,
}

/// The locked build path without one of its locked items: how the population changes when that
/// item's constraint is dropped and every other one kept.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ItemFlowLeaveOneOut {
    /// The locked item left out. See more: <https://api.deadlock-api.com/v1/assets/items>
    pub item_id: u32,
    /// Its locked stage column.
    pub column: u32,
    pub wins: u64,
    pub matches: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ItemFlowStats {
    pub nodes: Vec<ItemFlowNode>,
    pub edges: Vec<ItemFlowEdge>,
    /// Totals for the locked build-path population (all filters applied). Denominator for pick rate.
    pub summary: ItemFlowSummary,
    /// Totals ignoring the locked build path (item filters only). Denominator for chained pick rate.
    pub baseline: ItemFlowSummary,
    /// Distinct baseline games that bought any upgrade in each stage column (index = column).
    /// `reached / baseline.matches` shows how survivorship-selected a (late) stage is.
    pub reached_per_column: Vec<u64>,
    /// Of `reached_per_column`, the games that were won (index = column). `reached_wins / reached`
    /// is the win rate of games that got that far, the fair baseline for a build ending there.
    #[serde(default)]
    pub reached_wins_per_column: Vec<u64>,
    /// `reached_per_column` for the locked build path's games (`summary`). Late stages hold long
    /// games only, so an item bought there is compared with the build's games that got that far.
    #[serde(default)]
    pub summary_reached_per_column: Vec<u64>,
    /// Of `summary_reached_per_column`, the games that were won (index = column).
    #[serde(default)]
    pub summary_reached_wins_per_column: Vec<u64>,
    /// One entry per locked item, in request order: the totals of the locked build path without that
    /// item. `summary` against an entry is what that one item adds to the build. Empty without locks.
    pub leave_one_out: Vec<ItemFlowLeaveOneOut>,
}

/// Net-worth-at-buy bucket size (souls) for win-rate standardization.
const NW_BUCKET: u32 = 5000;

/// Normal-mode phase boundaries (seconds): 0-9m, 9-20m, 20-30m, 30m+ — aligned to the stats
/// time-series snapshots that `net_worth_at_buy` is derived from. A purchase at a boundary minute
/// falls into the later phase (`b <= buy_time`).
const TIME_PHASE_BOUNDARIES: &[u32] = &[540, 1200, 1800];
/// Number of normal-mode columns (`TIME_PHASE_BOUNDARIES.len() + 1`).
const TIME_PHASE_COLUMNS: u8 = 4;

/// Seconds of buy phase between two street-brawl rounds (`street_brawl.buy_time` in
/// `/v1/assets/generic-data`, 50 for every round). `round_duration_s` leaves it out, so the plain
/// running sum of round durations falls one buy phase further behind the game clock per round.
const BRAWL_BUY_TIME_S: u32 = 50;

/// `WITH` entry: the sorted upgrade ids, whose 1-based positions `by_column` holds (see
/// [`build_edges_query`]). Every query that selects `by_column` needs it.
const UPGRADE_IDS_WITH: &str = "(SELECT arraySort(groupArray(id)) FROM items WHERE type = 'upgrade'
            HAVING throwIf(count() > 255, 'too many upgrades for UInt8 positions') = 0) AS u_ids";

/// The 0-based normal-mode column of a purchase at `buy_time_expr`. `b <= buy_time` puts a
/// boundary minute into the *later* phase (e.g. 9:00 → 9-20m), so a 12-minute purchase lands in
/// 9-20m, never in 0-9m. One comparison per boundary (never above `TIME_PHASE_COLUMNS - 1`)
/// instead of a lambda: it runs once per purchase, ~100M times a week.
fn time_phase_expr(buy_time_expr: &str) -> String {
    let raw = TIME_PHASE_BOUNDARIES
        .iter()
        .map(|b| format!("({buy_time_expr} >= {b})"))
        .join(" + ");
    format!("toUInt8({raw})")
}

/// The street-brawl columns (rounds) of `query`.
fn brawl_phase_count(query: &ItemFlowStatsQuery) -> u8 {
    query.phase_count.unwrap_or(4).clamp(2, 12)
}

/// Whether the query reads the materialized `upgrades.*` from the base table with projections off,
/// see [`upgrades_source`].
fn reads_base_upgrades(query: &ItemFlowStatsQuery, is_brawl: bool) -> bool {
    is_brawl || !is_non_empty(query.hero_ids.as_deref())
}

/// `WITH` aliases for the upgrade purchases (upgrade-only, `buy_time > 0`, corrupted purchases
/// excluded; migration 42) and the settings that go with them.
///
/// Hero-filtered queries rebuild them from `items.*`/`stats.*`, which the
/// `item_stats_by_hero_mode_badge_v2` projection holds; the materialized `upgrades.*` columns rule
/// the projection out. Measured on one hero, 7 days: 1/3-1/10 the bytes and 1/3-1/6 the CPU. They
/// also count the few rows whose `upgrades.*` were materialized empty. Without a hero filter the
/// projection can't prune and the rebuild is 25-40% dearer, and street brawl never uses it
/// (`street_brawl_rounds.*` isn't in it), so those read `upgrades.*` from the base table.
fn upgrades_source(query: &ItemFlowStatsQuery, is_brawl: bool) -> (String, &'static str) {
    if reads_base_upgrades(query, is_brawl) {
        return (
            "WITH
        upgrades.item_id AS upgrade_item_ids,
        upgrades.game_time_s AS upgrade_buy_times,
        upgrades.net_worth_at_buy AS upgrade_net_worths"
                .to_owned(),
            ", optimize_use_projections = 0",
        );
    }
    let keep = format!(
        "dictHas('default.upgrade_items_dict', toUInt64(x)) AND t > 0 AND {}",
        not_corrupted_sql("u")
    );
    (
        format!(
            "WITH
        arrayFilter((x, t, u) -> {keep}, items.item_id, items.game_time_s, items.upgrade_info) AS upgrade_item_ids,
        arrayFilter((t, x, u) -> {keep}, items.game_time_s, items.item_id, items.upgrade_info) AS upgrade_buy_times,
        arrayMap(
            bt -> coalesce(arrayElementOrNull(stats.net_worth, arrayFirstIndex(ts -> ts >= bt, stats.time_stamp_s) - 1), arrayElementOrNull(stats.net_worth, 1), net_worth),
            upgrade_buy_times
        ) AS upgrade_net_worths"
        ),
        "",
    )
}

struct QueryParts {
    /// Match filters and the scalar player filters (hero, account, net worth), as an explicit
    /// `PREWHERE`. Left to itself, `ClickHouse` ran the lock `arrayExists` lambdas first, on every
    /// scanned row: a narrow badge range keeps ~3% of them. Measured on a 2.5-month, badge 91+, two
    /// lock request: nodes -23% and edges -27% wall time; with a hero filter, edges -89%.
    prewhere: String,
    /// ` AND hasAll(<item ids column>, [<locked ids>])` (empty without locks), appended to the
    /// nodes and edges `PREWHERE`. Implied by the lock clauses, but cheap: it drops the rows
    /// outside the build path before the hero path rebuilds `upgrade_*` from `items.*`/`stats.*`
    /// (a `dictHas` per item). Measured on a 6-lock, one-hero, 2-week sweep: nodes -36% and edges
    /// -38% CPU, -27/-33% wall time, -9/-14% memory, identical results.
    locked_prewhere: String,
    /// Array player filters (items, ability order) including the locked build path.
    player_filters: String,
    /// Array player filters excluding the locked build path (for the baseline population).
    base_player_filters: String,
    /// Boolean predicate selecting the locked build-path population (`1` when nothing is locked),
    /// over the names of `locks_with`. Combined with `base_player_filters` via conditional
    /// aggregation for the summary totals.
    locked_predicate: String,
    /// `WITH` entries `, <clause> AS locked_<i>`, one per lock, for the totals query.
    locks_with: String,
    /// The normal-mode column of a purchase at `e.buy_time` in the nodes query.
    column_expr: String,
    /// Street brawl only, see [`BrawlParts`].
    brawl: Option<BrawlParts>,
    /// `ARRAY JOIN` entry flagging each purchase that is the player's first of that item in its
    /// column (`first = 1`), among those the nodes query keeps; counts the distinct buyers.
    first_purchase: String,
    /// `... AS by_column`: per stage column, the distinct items the player bought in it, as 1-based
    /// positions in `u_ids` (see [`build_edges_query`]).
    by_column_select: String,
    /// `WITH` entry: the columns of the player's purchases, for the totals query.
    bought_columns: String,
    /// `[countIf(...), ...] AS reached_per_column` over the baseline population for the totals query,
    /// and the same over the locked build path (`summary_reached_*`).
    reached_select: String,
    /// `loo_wins` / `loo_matches` arrays for the totals query: per locked item, the locked population
    /// with every lock but that one.
    leave_one_out_select: String,
    /// See [`upgrades_source`]; goes right before the `SELECT` that reads `match_player`.
    upgrades_with: String,
    /// Appended to the `SETTINGS` of every query.
    extra_settings: &'static str,
}

/// Street brawl columns are rounds. The cut after round `k` is the running sum of
/// `street_brawl_rounds.round_duration_s` plus the `k - 1` buy phases ([`BRAWL_BUY_TIME_S`])
/// played between those rounds. Round `k`'s fight really ends one opening buy phase (~56 s) after
/// that cut, and round `k + 1`'s draft starts right at its end, so the cut sits in the quiet part
/// of round `k`, clear of both drafts even when `round_duration_s` is off by tens of seconds.
/// Measured on 359 street-brawl matches (36,681 upgrade purchases) against the drafts found by
/// clustering the purchases: 99.8-100% of each round's purchases land in their round; the
/// running sum alone kept 63%, 43% and 40% of rounds 3, 4 and 5. A purchase's round was
/// `least(arrayCount(s -> s < gt, arrayCumSum(<durations>)), n)`: a lambda in the per-purchase
/// lambda, which copied the match's rounds array once per purchase (four times over in edges).
/// Instead, an inner `SELECT` reads the first `n` round ends as scalars (`round_end_<k>`, no
/// round → never passed), and a purchase's round is the number of them below its buy time. They
/// must be columns of a subquery to stay out of the lambdas: as aliases of the same `SELECT`,
/// `ClickHouse` inlines them into the lambda again. Measured on 30 days of street brawl: edges
/// -31%, nodes -42% and totals -44% CPU, identical results.
struct BrawlParts {
    /// `..., round_end_1, ...`: the round ends, for the `SELECT` that reads `match_player`.
    round_ends_select: String,
    /// Round transitions (`phase_count - 1`), the edges query's columns.
    transitions: u8,
    /// `Array(UInt8)`, per purchase its 0-based round (255 without a buy time), over the round ends.
    purchase_columns: String,
}

#[expect(
    clippy::too_many_lines,
    reason = "one linear query builder reads clearer than split helpers"
)]
fn query_parts(query: &ItemFlowStatsQuery) -> QueryParts {
    let scalar_filters = PlayerFilters {
        hero_ids: query.hero_ids.as_deref(),
        account_ids: query.account_ids.as_deref(),
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        ..Default::default()
    };
    let mut scalar_filter_vec = scalar_filters.build();
    // In street brawl, stages are rounds (variable per match) rather than fixed time phases.
    let is_brawl = query.game_mode.as_deref() == Some(&[GameMode::StreetBrawl]);
    let base_filter_vec = PlayerFilters {
        include_item_ids: query.include_item_ids.as_deref(),
        exclude_item_ids: query.exclude_item_ids.as_deref(),
        items_from_upgrades: reads_base_upgrades(query, is_brawl),
        ability_order_prefix: query.ability_order_prefix.as_deref(),
        ability_unlock_order_prefix: query.ability_unlock_order_prefix.as_deref(),
        ..Default::default()
    }
    .build();
    let count = if is_brawl {
        brawl_phase_count(query)
    } else {
        TIME_PHASE_COLUMNS
    };
    // Street brawl: the round ends a purchase can be past, see [`BrawlParts`].
    let round_ends = (1..count).map(|k| format!("round_end_{k}")).collect_vec();
    // The 0-based column a purchase at `buy_time_expr` falls into, matching node placement. In
    // street brawl, the number of ended rounds (strict `<`: a purchase made exactly at a round
    // boundary stays in the ending round), at most `count - 1`.
    let column_of = |buy_time_expr: &str| -> String {
        if is_brawl {
            format!(
                "toUInt8({})",
                round_ends
                    .iter()
                    .map(|end| format!("({end} < {buy_time_expr})"))
                    .join(" + ")
            )
        } else {
            time_phase_expr(buy_time_expr)
        }
    };

    // Locked build path: each item must have been bought *in* its locked stage column (not merely
    // by that point), so the population matches exactly where the item is shown in the graph.
    let purchase_col = column_of("gt");
    let locked_clauses = query
        .locked_item_ids
        .iter()
        .flatten()
        .zip(query.locked_columns.iter().flatten())
        .map(|(id, col)| {
            format!(
                "arrayExists((iid, gt) -> iid = {id} AND gt > 0 AND {purchase_col} = {col}, upgrade_item_ids, upgrade_buy_times)"
            )
        })
        .collect_vec();
    // The totals query names each lock once in its `WITH` and combines the names: spelled out, the
    // leave-one-out sets repeat every clause ~2n times, and 25 locks broke `max_ast_elements`.
    let locks_with = locked_clauses
        .iter()
        .enumerate()
        .map(|(i, clause)| format!(",\n        {clause} AS locked_{i}"))
        .join("");
    let locked_names = (0..locked_clauses.len())
        .map(|i| format!("locked_{i}"))
        .collect_vec();
    // Per locked item, the predicate of all the other locks (`1` when it is the only one).
    let others = (0..locked_names.len())
        .map(|skip| {
            let rest = locked_names
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != skip)
                .map(|(_, name)| name.as_str())
                .collect_vec();
            and_all(&rest)
        })
        .collect_vec();
    let leave_one_out_select = if others.is_empty() {
        "CAST([], 'Array(UInt64)') AS loo_wins, CAST([], 'Array(UInt64)') AS loo_matches".to_owned()
    } else {
        format!(
            "[{}] AS loo_wins, [{}] AS loo_matches",
            others
                .iter()
                .map(|p| format!("countIf(won AND ({p}))"))
                .join(", "),
            others.iter().map(|p| format!("countIf({p})")).join(", "),
        )
    };
    let locked_predicate = and_all(&locked_names);
    let base_player_filters = join_filters(&base_filter_vec);
    let player_filters = format!("{base_player_filters}{}", join_filters(&locked_clauses));
    let locked_ids = query
        .locked_item_ids
        .iter()
        .flatten()
        .zip(query.locked_columns.iter().flatten())
        .map(|(id, _)| id.to_string())
        .collect_vec();
    let locked_prewhere = if locked_ids.is_empty() {
        String::new()
    } else {
        let ids_column = if reads_base_upgrades(query, is_brawl) {
            "upgrades.item_id"
        } else {
            "items.item_id"
        };
        format!(" AND hasAll({ids_column}, [{}])", locked_ids.join(", "))
    };
    let scope = MatchScope::new(
        query.match_mode.as_deref(),
        query.game_mode.as_deref(),
        query.match_info(),
    );
    // An account's matches from `player_match_stats` (sorted by account) instead of the
    // `match_player` account bloom filters, which are checked over every granule of the window.
    scalar_filter_vec.extend(account_match_prefilter(scalar_filters, &scope));
    let prewhere = format!("{}{}", scope.sql(), join_filters(&scalar_filter_vec));

    let column_expr = column_of("e.buy_time");
    let brawl = is_brawl.then(|| BrawlParts {
        round_ends_select: format!(
            "arrayResize(arrayMap((s, k) -> s + {BRAWL_BUY_TIME_S} * k, arrayCumSum(`street_brawl_rounds.round_duration_s`), range(length(`street_brawl_rounds.round_duration_s`))), {}, 18446744073709551615) AS round_ends, {}",
            round_ends.len(),
            round_ends
                .iter()
                .enumerate()
                .map(|(i, end)| format!("round_ends[{}] AS {end}", i.saturating_add(1)))
                .join(", ")
        ),
        transitions: count.saturating_sub(1),
        purchase_columns: format!(
            "arrayMap(gt -> if(gt > 0, {purchase_col}, 255), upgrade_buy_times)"
        ),
    });

    // Purchases the nodes query drops (`buy_time > 0 AND nw > 0`) go to a column of their own, so
    // they never take the first slot of a kept purchase.
    let first_purchase = if is_brawl {
        "arrayEnumerateUniq(arrayMap((gt, bnw, c) -> if(gt > 0 AND bnw > 0, c, 255), upgrade_buy_times, upgrade_net_worths, purchase_columns), upgrade_item_ids)".to_owned()
    } else {
        format!(
            "arrayEnumerateUniq(arrayMap((gt, bnw) -> if(gt > 0 AND bnw > 0, {purchase_col}, 255), upgrade_buy_times, upgrade_net_worths), upgrade_item_ids)"
        )
    };
    let by_column_select = format!(
        "arrayMap(c -> arrayMap(x -> transform(x, u_ids, arrayMap(i -> toUInt8(i), arrayEnumerate(u_ids)), toUInt8(0)), c), [{}]) AS by_column",
        (0..count)
            .map(|c| {
                if is_brawl {
                    format!(
                        "arrayDistinct(arrayFilter((iid, k) -> k = {c}, upgrade_item_ids, purchase_columns))"
                    )
                } else {
                    format!(
                        "arrayDistinct(arrayFilter((iid, gt) -> gt > 0 AND {purchase_col} = {c}, upgrade_item_ids, upgrade_buy_times))"
                    )
                }
            })
            .join(", ")
    );
    let bought_columns =
        format!("arrayMap(gt -> {purchase_col}, arrayFilter(gt -> gt > 0, upgrade_buy_times))");
    // Baseline games that bought any upgrade in each stage column, as one Array(UInt64). A row is one
    // player in one match, so a count is the number of games.
    let reached_cols = (0..count)
        .map(|c| format!("countIf(has(bought_columns, {c}))"))
        .join(", ");
    let reached_win_cols = (0..count)
        .map(|c| format!("countIf(won AND has(bought_columns, {c}))"))
        .join(", ");
    // Without locks the build's games are the baseline's, and the same text lets ClickHouse count them once.
    let locked_and = if locked_names.is_empty() {
        String::new()
    } else {
        format!("({locked_predicate}) AND ")
    };
    let summary_reached_cols = (0..count)
        .map(|c| format!("countIf({locked_and}has(bought_columns, {c}))"))
        .join(", ");
    let summary_reached_win_cols = (0..count)
        .map(|c| format!("countIf(won AND {locked_and}has(bought_columns, {c}))"))
        .join(", ");
    let reached_select = format!(
        "[{reached_cols}] AS reached_per_column, [{reached_win_cols}] AS reached_wins_per_column, \
         [{summary_reached_cols}] AS summary_reached_per_column, \
         [{summary_reached_win_cols}] AS summary_reached_wins_per_column"
    );
    let (upgrades_with, extra_settings) = upgrades_source(query, is_brawl);

    QueryParts {
        prewhere,
        locked_prewhere,
        player_filters,
        base_player_filters,
        locked_predicate,
        locks_with,
        column_expr,
        brawl,
        first_purchase,
        by_column_select,
        bought_columns,
        reached_select,
        leave_one_out_select,
        upgrades_with,
        extra_settings,
    }
}

/// Locked-path (`summary`) and baseline totals in a single scan via conditional aggregation.
/// `base_player_filters` restricts the baseline population; `locked_predicate` (a boolean) further
/// restricts it to the locked build path for the `s_*` columns.
fn build_totals_query(parts: &QueryParts) -> String {
    let QueryParts {
        prewhere,
        base_player_filters,
        locked_predicate: lp,
        locks_with,
        bought_columns,
        reached_select,
        leave_one_out_select,
        upgrades_with,
        extra_settings,
        brawl,
        ..
    } = parts;
    let (with, from) = match brawl {
        None => (
            format!("{upgrades_with},\n        {bought_columns} AS bought_columns{locks_with}"),
            format!("match_player\n    PREWHERE {prewhere}\n    WHERE TRUE {base_player_filters}"),
        ),
        Some(BrawlParts {
            round_ends_select, ..
        }) => (
            format!("WITH {bought_columns} AS bought_columns{locks_with}"),
            format!(
                "(
        {upgrades_with}
        SELECT won, account_id, kills, deaths, assists, net_worth, duration_s, upgrade_item_ids, upgrade_buy_times, {round_ends_select}
        FROM match_player
        PREWHERE {prewhere}
        WHERE TRUE {base_player_filters}
    )"
            ),
        ),
    };
    format!(
        "
    {with}
    SELECT
        countIf(won AND ({lp}))      AS s_wins,
        countIf((not won) AND ({lp})) AS s_losses,
        s_wins + s_losses             AS s_matches,
        uniqIf(account_id, {lp})      AS s_players,
        sumIf(kills, {lp})            AS s_total_kills,
        sumIf(deaths, {lp})           AS s_total_deaths,
        sumIf(assists, {lp})          AS s_total_assists,
        countIf(won)                  AS b_wins,
        countIf(not won)              AS b_losses,
        b_wins + b_losses             AS b_matches,
        uniq(account_id)              AS b_players,
        sum(kills)                    AS b_total_kills,
        sum(deaths)                   AS b_total_deaths,
        sum(assists)                  AS b_total_assists,
        avgIf(net_worth, {lp})        AS s_avg_net_worth,
        avgIf(duration_s, {lp})       AS s_avg_duration_s,
        avg(net_worth)                AS b_avg_net_worth,
        avg(duration_s)               AS b_avg_duration_s,
        {reached_select},
        {leave_one_out_select}
    FROM {from}
    SETTINGS log_comment = 'item_flow_stats_totals', apply_patch_parts = 0{extra_settings}
    "
    )
}

fn build_nodes_query(query: &ItemFlowStatsQuery, parts: &QueryParts) -> String {
    let QueryParts {
        prewhere,
        locked_prewhere,
        player_filters,
        column_expr,
        brawl,
        first_purchase,
        upgrades_with,
        extra_settings,
        ..
    } = parts;
    if let Some(BrawlParts {
        round_ends_select,
        purchase_columns,
        ..
    }) = brawl
    {
        // Street brawl has no net-worth standardization (see `nodes_from_cells`), so the cells
        // skip the net-worth bucket and group by the item's UInt8 position (`pos`, as in edges).
        let cells = format!(
            "SELECT
            column,
            transform(item_id, u_ids, arrayMap(i -> toUInt8(i), arrayEnumerate(u_ids)), toUInt8(0)) AS pos,
            countIf(won) AS cwins,
            count()      AS cm,
            countIf(first) AS cpl,
            sum(kills)   AS ck,
            sum(deaths)  AS cd,
            sum(assists) AS ca,
            sum(nw)      AS cnw
        FROM (
            WITH {purchase_columns} AS purchase_columns
            SELECT won, kills, deaths, assists, item_id, nw, first = 1 AS first, column
            FROM (
                {upgrades_with}
                SELECT won, kills, deaths, assists, upgrade_item_ids, upgrade_buy_times, upgrade_net_worths, {round_ends_select}
                FROM match_player
                PREWHERE {prewhere}{locked_prewhere}
                WHERE TRUE {player_filters}
            )
            ARRAY JOIN
                upgrade_item_ids AS item_id,
                upgrade_buy_times AS buy_time,
                upgrade_net_worths AS nw,
                purchase_columns AS column,
                {first_purchase} AS first
            WHERE buy_time > 0 AND nw > 0
        )
        GROUP BY column, pos"
        );
        return nodes_from_cells(query, &cells, "item_flow_stats_nodes", extra_settings, true);
    }
    let cells = format!(
        "SELECT
            column,
            item_id,
            intDiv(nw, {NW_BUCKET}) AS nb,
            countIf(won) AS cwins,
            count()      AS cm,
            countIf(first) AS cpl,
            sum(kills)   AS ck,
            sum(deaths)  AS cd,
            sum(assists) AS ca,
            sum(nw)      AS cnw
        FROM (
            SELECT
                match_id,
                account_id,
                won,
                kills,
                deaths,
                assists,
                item_id,
                nw,
                first,
                toUInt8(assumeNotNull({column_expr})) AS column
            FROM (
                {upgrades_with}
                SELECT match_id, account_id, won, kills, deaths, assists, item_id, buy_time, nw, first = 1 AS first
                FROM match_player
                ARRAY JOIN
                    upgrade_item_ids AS item_id,
                    upgrade_buy_times AS buy_time,
                    upgrade_net_worths AS nw,
                    {first_purchase} AS first
                PREWHERE {prewhere}{locked_prewhere}
                WHERE TRUE {player_filters}
                    AND buy_time > 0 AND nw > 0
            ) e
        )
        GROUP BY column, item_id, nb"
    );
    nodes_from_cells(query, &cells, "item_flow_stats_nodes", extra_settings, true)
}

/// The nodes rows from the rollup source of [`agg::sources`]. Street brawl's cells have no
/// net-worth bucket.
fn build_nodes_agg_query(query: &ItemFlowStatsQuery, stages: agg::Stages, source: &str) -> String {
    let (nb_select, nb_group) = match stages {
        agg::Stages::Normal => ("\n            nw_bucket AS nb,", ", nb"),
        agg::Stages::Brawl => ("", ""),
    };
    let cells = format!(
        "SELECT
            phase AS column,
            item_id,{nb_select}
            sum(n_wins) AS cwins,
            sum(n_buys) AS cm,
            sum(n_players) AS cpl,
            sum(sum_kills) AS ck,
            sum(sum_deaths) AS cd,
            sum(sum_assists) AS ca,
            sum(sum_net_worth_at_buy) AS cnw
        FROM {source}
        GROUP BY column, item_id{nb_group}"
    );
    nodes_from_cells(query, &cells, "item_flow_stats_nodes_agg", "", false)
}

/// The nodes query over `cells`, a `SELECT` of per (column, item, net-worth-at-buy bucket `nb`)
/// sums: `cwins`, `cm` (purchases), `cpl` (first purchases), `ck`, `cd`, `ca` and `cnw`. Street
/// brawl cells are per (column, item), without `nb`: per `pos`, the item's 1-based position in
/// `u_ids`, when `brawl_by_pos`, else per `item_id`.
fn nodes_from_cells(
    query: &ItemFlowStatsQuery,
    cells: &str,
    log_comment: &str,
    extra_settings: &str,
    brawl_by_pos: bool,
) -> String {
    let min_matches = query.min_matches.unwrap_or(20);
    // Net worth resets each round in street brawl, so net-worth-at-buy is not a meaningful
    // "ahead-ness" measure there — fall back to the raw win rate for the adjusted field.
    let (adjusted_win_rate_expr, with_head, source) =
        if query.game_mode.as_deref() == Some(&[GameMode::StreetBrawl]) && brawl_by_pos {
            (
                "sum(cwins) / sum(cm)",
                format!("{UPGRADE_IDS_WITH}, "),
                "(SELECT * EXCEPT pos, toUInt32(u_ids[pos]) AS item_id FROM cells)",
            )
        } else if query.game_mode.as_deref() == Some(&[GameMode::StreetBrawl]) {
            ("sum(cwins) / sum(cm)", String::new(), "cells")
        } else {
            (
                "sum(w * (cwins / cm)) / sum(w)",
                String::new(),
                "(SELECT *, sum(cm) OVER (PARTITION BY column, nb) AS w FROM cells)",
            )
        };
    // Per (column, item) stats plus a net-worth-standardized win rate: each item's win rate is
    // re-weighted across net-worth-at-buy buckets to the stage-wide net-worth distribution (`ref`),
    // so the "richer buyers win more" confound is removed. Raw wins/matches are kept for pick rate
    // and Wilson CIs. `ref` is a window over `cells`: a join with a second CTE reference would scan
    // `match_player` twice.
    format!(
        "
    WITH {with_head}cells AS (
        {cells}
    )
    SELECT
        column,
        item_id,
        sum(cwins)                  AS wins,
        toUInt64(sum(cm) - sum(cwins)) AS losses,
        sum(cm)                     AS matches,
        sum(cpl)              AS players,
        sum(ck)               AS total_kills,
        sum(cd)               AS total_deaths,
        sum(ca)               AS total_assists,
        {adjusted_win_rate_expr}       AS adjusted_win_rate,
        sum(cnw) / sum(cm)             AS avg_net_worth_at_buy
    FROM {source}
    GROUP BY column, item_id
    HAVING matches >= {min_matches}
    ORDER BY column ASC, matches DESC
    SETTINGS log_comment = '{log_comment}', apply_patch_parts = 0{extra_settings}
    "
    )
}

fn build_edges_query(query: &ItemFlowStatsQuery, parts: &QueryParts) -> String {
    let QueryParts {
        prewhere,
        locked_prewhere,
        player_filters,
        by_column_select,
        upgrades_with,
        extra_settings,
        brawl,
        ..
    } = parts;
    let min_matches = query.min_matches.unwrap_or(20);
    if let Some(BrawlParts {
        round_ends_select,
        transitions,
        purchase_columns,
    }) = brawl
    {
        // As below, but grouped by the 2-byte (from, to) position key, which ClickHouse aggregates
        // in a direct-indexed table, with one count per round transition (`-Resample`): -57%
        // memory, same CPU. A pair has a zero count for the transitions it never had, which the
        // `matches` floor of 1 drops.
        let min_matches = min_matches.max(1);
        return format!(
            "
    WITH {UPGRADE_IDS_WITH}
    SELECT
        toUInt8(j - 1)            AS from_column,
        toUInt32(u_ids[from_pos]) AS from_item_id,
        toUInt32(u_ids[to_pos])   AS to_item_id,
        wins,
        toUInt64(matches - wins)  AS losses,
        matches
    FROM (
        SELECT
            from_pos,
            to_pos,
            countIfResample(0, {transitions}, 1)(won, toUInt8(i - 1)) AS wins_per_column,
            countResample(0, {transitions}, 1)(toUInt8(i - 1))        AS matches_per_column
        FROM (
            WITH {purchase_columns} AS purchase_columns
            SELECT won, {by_column_select}
            FROM (
                {upgrades_with}
                SELECT won, upgrade_item_ids, upgrade_buy_times, {round_ends_select}
                FROM match_player
                PREWHERE {prewhere}{locked_prewhere}
                WHERE TRUE {player_filters}
            )
        )
        ARRAY JOIN arrayPopBack(arrayEnumerate(by_column)) AS i
        ARRAY JOIN by_column[i] AS from_pos
        ARRAY JOIN by_column[i + 1] AS to_pos
        GROUP BY from_pos, to_pos
    )
    ARRAY JOIN arrayEnumerate(matches_per_column) AS j, wins_per_column AS wins, matches_per_column AS matches
    WHERE matches >= {min_matches}
    ORDER BY matches DESC
    SETTINGS log_comment = 'item_flow_stats_edges', apply_patch_parts = 0{extra_settings}
    "
        );
    }
    // Per player, the distinct items of each column; one transition per item in column c and item
    // in column c+1, so each counts at most once per match. Read straight off the player's row: an
    // ARRAY JOIN regrouped by player held every purchase in one hash table (~20 GiB for a season).
    // Items are grouped by their 1-based UInt8 position in the sorted upgrade ids, decoded after
    // the GROUP BY: the 1.2B transitions of a popular item's month then hash a 3-byte key instead
    // of 9 bytes, and the ARRAY JOINs copy 1-byte instead of 4-byte arrays. Measured on that
    // shape: CPU -19..-24%, memory -41%, identical results.
    format!(
        "
    WITH {UPGRADE_IDS_WITH}
    SELECT
        from_column,
        toUInt32(u_ids[from_pos]) AS from_item_id,
        toUInt32(u_ids[to_pos])   AS to_item_id,
        countIf(won)     AS wins,
        countIf(not won) AS losses,
        wins + losses    AS matches
    FROM (
        {upgrades_with}
        SELECT won, {by_column_select}
        FROM match_player
        PREWHERE {prewhere}{locked_prewhere}
        WHERE TRUE {player_filters}
    )
    ARRAY JOIN arrayPopBack(arrayEnumerate(by_column)) AS i
    ARRAY JOIN by_column[i] AS from_pos
    ARRAY JOIN by_column[i + 1] AS to_pos
    GROUP BY toUInt8(i - 1) AS from_column, from_pos, to_pos
    HAVING matches >= {min_matches}
    ORDER BY matches DESC
    SETTINGS log_comment = 'item_flow_stats_edges', apply_patch_parts = 0{extra_settings}
    "
    )
}

/// The edges query over the rollup source of [`agg::sources`].
fn build_edges_agg_query(query: &ItemFlowStatsQuery, source: &str) -> String {
    let min_matches = query.min_matches.unwrap_or(20);
    format!(
        "
    SELECT
        from_column,
        from_item_id,
        to_item_id,
        sum(n_wins)                           AS wins,
        toUInt64(sum(n_matches) - wins)       AS losses,
        sum(n_matches)                        AS matches
    FROM {source}
    GROUP BY from_column, from_item_id, to_item_id
    HAVING matches >= {min_matches}
    ORDER BY matches DESC
    SETTINGS log_comment = 'item_flow_stats_edges_agg', apply_patch_parts = 0
    "
    )
}

/// The totals query over the rollup source of [`agg::sources`], with `columns` stages. Without
/// locks, the locked build path is the baseline, so `summary` repeats it. It reads `players_state`,
/// so the columns cache stays off ([`ROLLUP_STATE_SETTINGS`]).
fn build_totals_agg_query(source: &str, columns: u8) -> String {
    let reached = |name: &str| (0..columns).map(|c| format!("sum({name}_{c})")).join(", ");
    let reached_cols = reached("n_reached");
    let reached_win_cols = reached("n_reached_wins");
    format!(
        "
    SELECT
        sum(n_wins)                              AS s_wins,
        toUInt64(sum(n_rows) - s_wins)           AS s_losses,
        s_wins + s_losses                        AS s_matches,
        uniqCombinedMerge(14)(players_state)     AS s_players,
        sum(sum_kills)                           AS s_total_kills,
        sum(sum_deaths)                          AS s_total_deaths,
        sum(sum_assists)                         AS s_total_assists,
        s_wins                                   AS b_wins,
        s_losses                                 AS b_losses,
        s_matches                                AS b_matches,
        s_players                                AS b_players,
        s_total_kills                            AS b_total_kills,
        s_total_deaths                           AS b_total_deaths,
        s_total_assists                          AS b_total_assists,
        sum(sum_net_worth) / sum(n_rows)         AS s_avg_net_worth,
        sum(sum_duration_s) / sum(n_rows)        AS s_avg_duration_s,
        s_avg_net_worth                          AS b_avg_net_worth,
        s_avg_duration_s                         AS b_avg_duration_s,
        [{reached_cols}] AS reached_per_column,
        [{reached_win_cols}] AS reached_wins_per_column,
        reached_per_column                       AS summary_reached_per_column,
        reached_wins_per_column                  AS summary_reached_wins_per_column,
        CAST([], 'Array(UInt64)') AS loo_wins,
        CAST([], 'Array(UInt64)') AS loo_matches
    FROM {source}
    SETTINGS log_comment = 'item_flow_stats_totals_agg', apply_patch_parts = 0{ROLLUP_STATE_SETTINGS}
    "
    )
}

cached_ch_query! {
    fn run_nodes_query(3600) -> Vec<ItemFlowNode>;
}

/// The upgrade ids, the items `default.upgrade_items_dict` holds (same source query): the include
/// rollups serve a request including one of them (see [`agg::sources`]).
#[once(ttl_secs = 600)]
async fn upgrade_item_ids(
    ch_client: &clickhouse::Client,
) -> clickhouse::error::Result<Arc<HashSet<u32>>> {
    let ids = ch_client
        .query("SELECT DISTINCT toUInt32(id) FROM items WHERE type = 'upgrade' SETTINGS log_comment = 'item_flow_stats_upgrade_ids'")
        .fetch_all_tracked::<u32>()
        .await?;
    Ok(Arc::new(ids.into_iter().collect()))
}

cached_ch_query! {
    fn run_edges_query(3600) -> Vec<ItemFlowEdge>;
}

/// Combined locked-path + baseline totals, one row.
#[derive(Debug, Clone, Default, Row, Serialize, Deserialize)]
struct ItemFlowTotalsRow {
    s_wins: u64,
    s_losses: u64,
    s_matches: u64,
    s_players: u64,
    s_total_kills: u64,
    s_total_deaths: u64,
    s_total_assists: u64,
    b_wins: u64,
    b_losses: u64,
    b_matches: u64,
    b_players: u64,
    b_total_kills: u64,
    b_total_deaths: u64,
    b_total_assists: u64,
    s_avg_net_worth: f64,
    s_avg_duration_s: f64,
    b_avg_net_worth: f64,
    b_avg_duration_s: f64,
    reached_per_column: Vec<u64>,
    #[serde(default)]
    reached_wins_per_column: Vec<u64>,
    #[serde(default)]
    summary_reached_per_column: Vec<u64>,
    #[serde(default)]
    summary_reached_wins_per_column: Vec<u64>,
    loo_wins: Vec<u64>,
    loo_matches: Vec<u64>,
}

cached_ch_query! {
    fn run_totals_query(3600) -> ItemFlowTotalsRow = fetch_totals;
}

async fn fetch_totals(
    ch_client: &clickhouse::Client,
    query_str: &str,
) -> clickhouse::error::Result<ItemFlowTotalsRow> {
    Ok(ch_client
        .query(query_str)
        .fetch_all_tracked::<ItemFlowTotalsRow>()
        .await?
        .into_iter()
        .next()
        .unwrap_or_default())
}

async fn get_item_flow_stats(
    ch_client: &clickhouse::Client,
    mut query: ItemFlowStatsQuery,
) -> APIResult<ItemFlowStats> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    // The locks in request order, which `leave_one_out` follows.
    let locked_ids = query.locked_item_ids.clone().unwrap_or_default();
    let locked_columns = query.locked_columns.clone().unwrap_or_default();
    let (nodes, edges, totals) = if locked::applies(&query) {
        // One scan for the locked path, the baseline from the unlocked totals (see `locked`).
        let locked_query = locked::build_locked_query(&query, &query_parts(&query));
        let baseline_query = build_totals_query(&query_parts(&locked::unlocked(&query)));
        debug!(?locked_query, ?baseline_query);
        let (rows, baseline) = tokio::try_join!(
            locked::run_locked_query(ch_client, &locked_query),
            run_totals_query(ch_client, &baseline_query),
        )?;
        let (nodes, edges, totals) = locked::split(&rows, baseline, locked_ids.len());
        (Arc::new(nodes), Arc::new(edges), totals)
    } else {
        let upgrades = if agg::wants_upgrade_ids(&query) {
            upgrade_item_ids(ch_client)
                .await
                .inspect_err(|e| warn!("upgrade ids for the item-flow rollups failed: {e}"))
                .ok()
        } else {
            None
        };
        let (nodes_query, edges_query, totals_query) =
            if let Some((stages, [nodes, edges, totals])) =
                agg::sources(&query, upgrades.as_deref())
            {
                (
                    build_nodes_agg_query(&query, stages, &nodes),
                    build_edges_agg_query(&query, &edges),
                    build_totals_agg_query(&totals, stages.columns()),
                )
            } else {
                let parts = query_parts(&query);
                (
                    build_nodes_query(&query, &parts),
                    build_edges_query(&query, &parts),
                    build_totals_query(&parts),
                )
            };
        debug!(?nodes_query, ?edges_query, ?totals_query);
        tokio::try_join!(
            run_nodes_query(ch_client, &nodes_query),
            run_edges_query(ch_client, &edges_query),
            run_totals_query(ch_client, &totals_query),
        )?
    };
    // avgIf over an empty population yields NaN; JSON can't represent it, so coalesce to 0.
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    Ok(ItemFlowStats {
        nodes: Arc::unwrap_or_clone(nodes),
        edges: Arc::unwrap_or_clone(edges),
        summary: ItemFlowSummary {
            wins: totals.s_wins,
            losses: totals.s_losses,
            matches: totals.s_matches,
            players: totals.s_players,
            total_kills: totals.s_total_kills,
            total_deaths: totals.s_total_deaths,
            total_assists: totals.s_total_assists,
            avg_net_worth: finite(totals.s_avg_net_worth),
            avg_duration_s: finite(totals.s_avg_duration_s),
        },
        baseline: ItemFlowSummary {
            wins: totals.b_wins,
            losses: totals.b_losses,
            matches: totals.b_matches,
            players: totals.b_players,
            total_kills: totals.b_total_kills,
            total_deaths: totals.b_total_deaths,
            total_assists: totals.b_total_assists,
            avg_net_worth: finite(totals.b_avg_net_worth),
            avg_duration_s: finite(totals.b_avg_duration_s),
        },
        leave_one_out: locked_ids
            .iter()
            .zip(&locked_columns)
            .zip(totals.loo_wins.iter().zip(&totals.loo_matches))
            .map(
                |((&item_id, &column), (&wins, &matches))| ItemFlowLeaveOneOut {
                    item_id,
                    column,
                    wins,
                    matches,
                },
            )
            .collect(),
        reached_per_column: totals.reached_per_column,
        reached_wins_per_column: totals.reached_wins_per_column,
        summary_reached_per_column: totals.summary_reached_per_column,
        summary_reached_wins_per_column: totals.summary_reached_wins_per_column,
    })
}

#[utoipa::path(
    get,
    path = "/item-flow-stats",
    params(ItemFlowStatsQuery),
    responses(
        (status = OK, description = "Item Flow Stats", body = ItemFlowStats),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch item flow stats")
    ),
    tags = ["Analytics"],
    summary = "Item Flow Stats",
    description = crate::routes::v1::analytics::describe("
Retrieves item build-flow statistics: per-phase item win/pick rates and the transitions between them.

Items are grouped into columns by the in-match phase they were bought in: fixed time phases (0-9m,
9-20m, 20-30m, 30m+) for `normal`, `phase_count` rounds for `street_brawl`. The response contains
`nodes` (items aggregated within a phase) and `edges` (transitions between an item and items in the
next phase). A locked build path can be supplied via `locked_item_ids` / `locked_columns` to
restrict the population to players who bought those items in the given stage columns.

Each node also carries `adjusted_win_rate`: the item's win rate standardized to the stage's
net-worth-at-buy distribution. Because players who are already ahead have more souls and buy items
sooner, raw win rate is heavily confounded by wealth; the adjusted figure re-weights each item's win
rate across net-worth buckets to the stage-wide distribution, isolating the item's contribution from
the buyer's lead. It is still observational, not a controlled/causal estimate. `reached_per_column`
gives the distinct baseline games that bought any upgrade in each column, so consumers can show how
survivorship-selected (e.g. long-game-only) a late stage is; `reached_wins_per_column` counts the won
ones among them, the win rate a build ending in that stage should be compared with.
`summary_reached_per_column` and `summary_reached_wins_per_column` count the same over the locked
build path's games, the win rate an item bought in that stage should be compared with.

Corrupted items (build 6712+, same item id as the normal item) are not counted as purchases; the
normal item they replaced still is.

Results are cached for **1 hour** based on the unique combination of query parameters provided.

    ")
)]
pub(super) async fn item_flow_stats(
    Query(mut query): Query<ItemFlowStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    let locked_ids_len = query.locked_item_ids.as_ref().map_or(0, Vec::len);
    let locked_cols_len = query.locked_columns.as_ref().map_or(0, Vec::len);
    if locked_ids_len != locked_cols_len {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "locked_item_ids and locked_columns must have the same length",
        ));
    }
    filter_protected_accounts(&state, &mut query.account_ids, None).await?;
    Box::pin(get_item_flow_stats(&state.ch_client_ro, query))
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    #[test]
    fn totals_agg_query_keeps_players_state_out_of_the_columns_cache() {
        let sql = build_totals_agg_query("default.item_flow_totals_agg", 3);
        assert_valid_sql(&sql);
        assert!(sql.contains("uniqCombinedMerge(14)(players_state)"));
        assert!(sql.contains("apply_patch_parts = 0, use_columns_cache = 0"));
    }

    #[test]
    fn item_filters_read_upgrades_only_off_the_projection() {
        let query = ItemFlowStatsQuery {
            min_unix_timestamp: Some(1_790_035_200),
            include_item_ids: Some(vec![1]),
            exclude_item_ids: Some(vec![2]),
            ..Default::default()
        };
        let sql = build_edges_query(&query, &query_parts(&query));
        assert_valid_sql(&sql);
        assert!(sql.contains("has(upgrades.item_id, 1)"));
        assert!(sql.contains("has(upgrades.item_id, 2)"));
        assert!(!sql.contains("hasAll(items.item_id"));

        // Hero-filtered queries are served by a projection without `upgrades.*`.
        let hero = ItemFlowStatsQuery {
            hero_ids: Some(vec![15]),
            ..query
        };
        let sql = build_edges_query(&hero, &query_parts(&hero));
        assert_valid_sql(&sql);
        assert!(sql.contains("hasAll(items.item_id, [1])"));
        assert!(!sql.contains("upgrades.item_id"));
    }

    #[test]
    fn locks_prefilter_nodes_and_edges_but_not_totals() {
        let hero = ItemFlowStatsQuery {
            hero_ids: Some(vec![15]),
            locked_item_ids: Some(vec![7, 9]),
            locked_columns: Some(vec![0, 2]),
            ..Default::default()
        };
        let parts = query_parts(&hero);
        for sql in [
            build_nodes_query(&hero, &parts),
            build_edges_query(&hero, &parts),
        ] {
            assert_valid_sql(&sql);
            assert!(sql.contains("AND hasAll(items.item_id, [7, 9])\n"), "{sql}");
        }
        assert!(!build_totals_query(&parts).contains("hasAll("));

        let no_hero = ItemFlowStatsQuery {
            hero_ids: None,
            ..hero
        };
        let sql = build_nodes_query(&no_hero, &query_parts(&no_hero));
        assert_valid_sql(&sql);
        assert!(sql.contains("AND hasAll(upgrades.item_id, [7, 9])\n"));
    }

    #[test]
    fn brawl_rounds_come_from_scalar_round_ends() {
        let query = ItemFlowStatsQuery {
            game_mode: Some(vec![GameMode::StreetBrawl]),
            phase_count: Some(6),
            locked_item_ids: Some(vec![7]),
            locked_columns: Some(vec![2]),
            ..Default::default()
        };
        let parts = query_parts(&query);
        for sql in [
            build_nodes_query(&query, &parts),
            build_edges_query(&query, &parts),
            build_totals_query(&parts),
        ] {
            assert_valid_sql(&sql);
            assert!(!sql.contains("arrayCount("), "{sql}");
            assert!(sql.contains("round_ends[5] AS round_end_5"), "{sql}");
            assert!(!sql.contains("round_end_6"), "{sql}");
        }
        assert!(build_edges_query(&query, &parts).contains("countResample(0, 5, 1)"));
    }

    #[test]
    fn brawl_round_ends_count_the_buy_phases_between_rounds() {
        let query = ItemFlowStatsQuery {
            game_mode: Some(vec![GameMode::StreetBrawl]),
            phase_count: Some(6),
            ..Default::default()
        };
        let parts = query_parts(&query);
        let round_ends = &parts
            .brawl
            .as_ref()
            .expect("street brawl")
            .round_ends_select;
        // Round k's cut is the sum of its k durations plus the k - 1 buy phases before it.
        assert!(
            round_ends.starts_with(
                "arrayResize(arrayMap((s, k) -> s + 50 * k, arrayCumSum(`street_brawl_rounds.round_duration_s`), range(length(`street_brawl_rounds.round_duration_s`))), 5, "
            ),
            "{round_ends}"
        );
        for sql in [
            build_nodes_query(&query, &parts),
            build_edges_query(&query, &parts),
            build_totals_query(&parts),
        ] {
            assert_valid_sql(&sql);
            assert!(sql.contains(round_ends.as_str()), "{sql}");
        }
    }

    #[test]
    fn totals_name_each_lock_once() {
        let locks = 25;
        let query = ItemFlowStatsQuery {
            game_mode: Some(vec![GameMode::Normal]),
            hero_ids: Some(vec![15]),
            locked_item_ids: Some((1..=locks).collect()),
            locked_columns: Some((0..locks).map(|i| i % 4).collect()),
            ..Default::default()
        };
        let sql = build_totals_query(&query_parts(&query));
        assert_valid_sql(&sql);
        assert_eq!(sql.matches("arrayExists(").count(), locks as usize);
        assert!(sql.contains("AS locked_24\n    SELECT"));
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::{assert_valid_sql, dump_sql};

    #[test]
    fn sql_dump() {
        dump_sql("item_flow_stats", |q: &ItemFlowStatsQuery| {
            let parts = query_parts(q);
            if locked::applies(q) {
                return [
                    locked::build_locked_query(q, &parts),
                    build_totals_query(&query_parts(&locked::unlocked(q))),
                ]
                .join("\n");
            }
            [
                build_totals_query(&parts),
                build_nodes_query(q, &parts),
                build_edges_query(q, &parts),
            ]
            .join("\n")
        });
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn item_flow_stats_build_nodes_query_is_valid_sql(query: ItemFlowStatsQuery) {
            assert_valid_sql(&build_nodes_query(&query, &query_parts(&query)));
        }

        #[test]
        fn item_flow_stats_build_edges_query_is_valid_sql(query: ItemFlowStatsQuery) {
            assert_valid_sql(&build_edges_query(&query, &query_parts(&query)));
        }

        #[test]
        fn item_flow_stats_build_totals_query_is_valid_sql(query: ItemFlowStatsQuery) {
            assert_valid_sql(&build_totals_query(&query_parts(&query)));
        }

        #[test]
        fn item_flow_stats_build_locked_query_is_valid_sql(query: ItemFlowStatsQuery) {
            assert_valid_sql(&locked::build_locked_query(&query, &query_parts(&query)));
        }
    }
}
