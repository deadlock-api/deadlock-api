pub mod ability_order_stats;
pub mod badge_distribution;
mod buff_stats;
pub mod build_item_stats;
mod common_filters;
pub mod game_stats;
pub mod hero_ban_stats;
pub mod hero_build_stats;
pub mod hero_comb_stats;
pub mod hero_counters_stats;
pub(crate) mod hero_pair_agg;
pub mod hero_scoreboard;
pub mod hero_stats;
pub mod hero_swap_stats;
pub mod hero_synergies_stats;
pub mod item_flow_stats;
pub(crate) mod item_permutation_stats;
pub mod item_stats;
pub mod item_wpa_stats;
mod kill_death_stats;
mod lane_common;
pub mod lane_matchup_stats;
pub mod lane_soul_curve;
pub mod player_performance_curve;
pub(crate) mod player_performance_curve_agg;
pub mod player_scoreboard;
mod player_stats_metrics;
mod power_up_buffs;
pub(crate) mod rollup_window;
pub mod scoreboard_types;

use core::time::Duration;

use axum::middleware::from_fn_with_state;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::context::AppState;
use crate::middleware::cache::CacheControlLayer;
use crate::middleware::cost_limit::clickhouse_cost;
use crate::services::clickhouse_budget;
use crate::services::rate_limiter;

#[derive(OpenApi)]
#[openapi(tags((name = "Analytics", description = "
Comprehensive game statistics and analysis endpoints.
Provides detailed performance metrics for heroes, items, and players, including hero synergies, counters, and combinations.
Features scoreboards for both heroes and players.
")))]
struct ApiDoc;

/// An endpoint description followed by the limits all analytics endpoints share with bulk
/// metadata and GraphQL.
fn describe(description: &str) -> String {
    rate_limiter::describe(description, clickhouse_budget::limits())
}

/// Appended to the `SETTINGS` of every query that reads the rollups' `players_state` column, the
/// `uniqCombined` states behind the player counts.
///
/// The columns cache of `ClickHouse` 26.11 leaks these states. It copies them into its entries
/// (`ColumnsCache::setMany` -> `ColumnAggregateFunction::insertRangeFrom`) but counts only their arena,
/// not the hash tables each state allocates on the heap: 1.9 GiB of live states against 611 MiB in
/// `system.columns_cache`. Part of them is never freed after eviction; they are still alive after
/// `SYSTEM DROP COLUMNS CACHE`. On 2026-11-30 this was ~55 GiB after 41 h of uptime (~1.2 KB per query,
/// all of it 1 KiB + 128 B medium-mode states). It failed unrelated queries and inserts with a total
/// `MEMORY_LIMIT_EXCEEDED`, and only a restart freed it. Daily image updates had hidden it since 11-25.
///
/// The setting turns the cache off for the whole query, so the partial days that these queries read
/// from `match_player` go uncached too. Remove it once a `ClickHouse` release with the leak fixed is running.
pub(crate) const ROLLUP_STATE_SETTINGS: &str = ", use_columns_cache = 0";

/// Responses are cached for at least 10 minutes, and until the query results behind them expire:
/// the endpoints cache those for an hour and answer from them until then.
pub(crate) const CACHE_CONTROL: CacheControlLayer = CacheControlLayer::new(Duration::from_mins(10))
    .with_stale_while_revalidate(Duration::from_mins(20))
    .until_cached_results_expire();

#[expect(
    deprecated,
    reason = "registers the deprecated per-hero hero-build-stats route"
)]
pub(super) fn router(state: &AppState) -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi()).merge(
        OpenApiRouter::new()
            .routes(routes!(ability_order_stats::ability_order_stats))
            .routes(routes!(ability_order_stats::ability_order_tree))
            .routes(routes!(ability_order_stats::ability_max_first_stats))
            .routes(routes!(player_stats_metrics::player_stats_metrics))
            .routes(routes!(kill_death_stats::kill_death_stats))
            .routes(routes!(hero_stats::hero_stats))
            .routes(routes!(hero_ban_stats::hero_ban_stats))
            .routes(routes!(hero_swap_stats::hero_swap_stats))
            .routes(routes!(hero_build_stats::hero_build_stats_by_heroes))
            .routes(routes!(hero_build_stats::hero_build_stats))
            .routes(routes!(item_stats::item_stats))
            .routes(routes!(item_wpa_stats::item_wpa_stats))
            .routes(routes!(item_permutation_stats::item_permutation_stats))
            .routes(routes!(item_flow_stats::item_flow_stats))
            .routes(routes!(hero_counters_stats::hero_counters_stats))
            .routes(routes!(hero_synergies_stats::hero_synergies_stats))
            .routes(routes!(hero_comb_stats::hero_comb_stats))
            .routes(routes!(lane_matchup_stats::lane_matchup_stats))
            .routes(routes!(lane_soul_curve::lane_soul_curve))
            .routes(routes!(build_item_stats::build_item_stats))
            .routes(routes!(badge_distribution::badge_distribution))
            .routes(routes!(game_stats::game_stats))
            .routes(routes!(buff_stats::buff_stats))
            .routes(routes!(player_performance_curve::player_performance_curve))
            .nest(
                "/scoreboards",
                OpenApiRouter::with_openapi(ApiDoc::openapi())
                    .routes(routes!(player_scoreboard::player_scoreboard))
                    .routes(routes!(hero_scoreboard::hero_scoreboard)),
            )
            .layer(from_fn_with_state(state.clone(), clickhouse_cost))
            .layer(CACHE_CONTROL),
    )
}
