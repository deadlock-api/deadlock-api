use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use utoipa_axum::router::OpenApiRouter;

use crate::context::AppState;
use crate::middleware::cors;
use crate::middleware::cost_limit::clickhouse_cost;
use crate::routes::v1::analytics::{
    self, badge_distribution, hero_comb_stats, hero_stats, item_stats, player_scoreboard,
};
use crate::routes::v1::{data_privacy, players};

pub mod v1;
pub mod v2;

pub(super) fn router(state: &AppState) -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        // The website's data-privacy forms; not part of the OpenAPI spec.
        .route(
            "/v1/data-privacy/request-deletion",
            post(data_privacy::request_deletion),
        )
        .route(
            "/v1/data-privacy/request-tracking",
            post(data_privacy::request_tracking),
        )
        // Aliases outside their families' routers, so each takes its family's cache policy
        // instead of the global 2-minute default.
        .route(
            "/v1/players/{account_id}/steam",
            get(players::steam::route::steam_single).layer(players::steam::CACHE_CONTROL),
        )
        .merge(
            OpenApiRouter::new()
                .route(
                    "/v1/analytics/hero-win-loss-stats",
                    get(hero_stats::hero_stats),
                )
                .route(
                    "/v1/analytics/hero-comb-win-loss-stats",
                    get(hero_comb_stats::hero_comb_stats),
                )
                .route(
                    "/v1/analytics/item-win-loss-stats",
                    get(item_stats::item_stats),
                )
                .route(
                    "/v1/matches/badge-distribution",
                    get(badge_distribution::badge_distribution),
                )
                .route(
                    "/v1/players/scoreboard",
                    get(player_scoreboard::player_scoreboard),
                )
                .layer(from_fn_with_state(state.clone(), clickhouse_cost))
                .layer(analytics::CACHE_CONTROL),
        )
        .nest("/v2", v2::router())
        .layer(cors::public())
        .nest("/v1", v1::router(state))
}
