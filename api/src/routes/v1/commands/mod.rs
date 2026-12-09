mod route;
mod variables;

use core::time::Duration;

use axum::middleware::from_fn_with_state;
use utoipa::OpenApi;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::context::AppState;
use crate::middleware::cache::CacheControlLayer;
use crate::middleware::cost_limit::clickhouse_cost;

#[derive(OpenApi)]
#[openapi(tags((name = "Commands", description = "
Integration endpoints for the [Deadlock Streamkit](https://streamkit.deadlock-api.com/).
Provides functionality to resolve dynamic command templates and variables for streaming overlays and chat commands.
Includes endpoints to retrieve available variables, resolve specific variables or command templates, and get widget version information.
")))]
struct ApiDoc;

pub(super) fn router(state: &AppState) -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(route::command_resolve))
        .routes(routes!(route::variables_resolve))
        .layer(from_fn_with_state(state.clone(), clickhouse_cost))
        .merge(
            OpenApiRouter::new()
                .routes(routes!(route::widget_versions))
                .routes(routes!(route::available_variables))
                .layer(
                    CacheControlLayer::new(Duration::from_hours(1))
                        .with_stale_while_revalidate(Duration::from_hours(1)),
                ),
        )
}
