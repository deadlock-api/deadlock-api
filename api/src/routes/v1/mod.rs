use utoipa_axum::router::OpenApiRouter;

use crate::context::AppState;
use crate::middleware::cors;

pub mod analytics;
pub(crate) mod assets;
mod auth;
pub mod builds;
mod commands;
mod crosshair;
pub(crate) mod data_privacy;
mod feedback;
pub(crate) mod graphql;
pub mod info;
mod leaderboard;
pub mod matches;
pub(crate) mod mcp;
mod patches;
mod patron;
pub mod players;
pub mod sql;

pub(super) fn router(state: &AppState) -> OpenApiRouter<AppState> {
    let credentialed = OpenApiRouter::new()
        .nest("/auth", auth::router())
        .nest("/patron", patron::router())
        .layer(axum::middleware::from_fn(cors::reject_foreign_cookies))
        .layer(cors::credentialed());

    OpenApiRouter::new()
        .nest("/matches", matches::router())
        .nest("/players", players::router(state))
        .nest("/leaderboard", leaderboard::router())
        .nest("/analytics", analytics::router(state))
        .nest("/builds", builds::router())
        .nest("/patches", patches::router())
        .nest("/commands", commands::router(state))
        .nest("/crosshair", crosshair::router())
        .nest("/info", info::router())
        .nest("/sql", sql::router())
        .nest("/assets", assets::router())
        .nest("/feedback", feedback::router())
        .merge(graphql::router())
        .merge(mcp::router(state))
        .layer(cors::public())
        .merge(credentialed)
}
