use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use tracing::debug;
use utoipa::{IntoParams, ToSchema};

use crate::context::AppState;
use crate::error::APIResult;
use crate::routes::v1::players::roster_stats::{RosterSide, RosterStatsQuery};
use crate::services::clickhouse_budget;
use crate::services::protected_accounts::{ensure_not_protected, protected_accounts};
use crate::services::rate_limiter::describe;
use crate::utils::match_modes::{GameMode, MatchMode};
use crate::utils::parse::comma_separated_deserialize_option;
use crate::utils::sql::{cached_ch_query, impl_match_info};
use crate::utils::types::AccountIdQuery;

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(super) struct EnemyStatsQuery {
    /// Comma-separated game modes. Valid values: `normal`, `street_brawl`. **Default:** `normal`.
    #[serde(
        default = "GameMode::default_list",
        deserialize_with = "GameMode::deserialize_list"
    )]
    #[param(value_type = Option<String>, default = "normal")]
    game_mode: Option<Vec<GameMode>>,
    /// Comma-separated match modes. Valid values: `unranked`, `private_lobby`, `coop_bot`, `ranked`, `server_test`, `tutorial`, `hero_labs`, `new_player_placement` (alias `calibration`). **Default:** `ranked,unranked`.
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(
            strategy = "proptest::option::of(proptest::collection::vec(proptest::prelude::any::<MatchMode>(), 0..=4))"
        )
    )]
    match_mode: Option<Vec<MatchMode>>,
    /// Filter matches based on their start time (Unix timestamp).
    min_unix_timestamp: Option<i64>,
    /// Filter matches based on their start time (Unix timestamp).
    max_unix_timestamp: Option<i64>,
    /// Filter matches based on their duration in seconds (up to 7000s).
    #[param(maximum = 7000)]
    min_duration_s: Option<u64>,
    /// Filter matches based on their duration in seconds (up to 7000s).
    #[param(maximum = 7000)]
    max_duration_s: Option<u64>,
    /// Filter matches based on their ID.
    min_match_id: Option<u64>,
    /// Filter matches based on their ID.
    max_match_id: Option<u64>,
    /// Filter based on the number of matches played.
    #[serde(default)]
    min_matches_played: Option<u64>,
    /// Filter based on the number of matches played.
    #[serde(default)]
    max_matches_played: Option<u64>,
}

impl_match_info!(EnemyStatsQuery, without_badge);

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct EnemyStats {
    pub enemy_id: u32,
    /// The amount of matches won against the enemy.
    wins: u64,
    matches_played: u64,
    matches: Vec<u64>,
}

fn build_query(account_id: u32, query: &EnemyStatsQuery) -> String {
    RosterStatsQuery {
        side: RosterSide::Enemy,
        account_id,
        game_mode: query.game_mode.as_deref(),
        match_mode: query.match_mode.as_deref(),
        match_info: query.match_info(),
        min_matches_played: query.min_matches_played,
        max_matches_played: query.max_matches_played,
        other_ids: None,
    }
    .build()
}

cached_ch_query! {
    /// Short-lived and small: an account's roster changes with every new match, and entries carry
    /// per-match arrays that the LRU only evicts when it needs room.
    fn run_query(60) -> Vec<EnemyStats>;
}

async fn get_enemy_stats(
    ch_client: &clickhouse::Client,
    account_id: u32,
    query: EnemyStatsQuery,
) -> APIResult<Arc<Vec<EnemyStats>>> {
    let query = build_query(account_id, &query);
    debug!(?query);
    Ok(run_query(ch_client, &query).await?)
}

#[utoipa::path(
    get,
    path = "/{account_id}/enemy-stats",
    params(AccountIdQuery, EnemyStatsQuery),
    responses(
        (status = OK, description = "Enemy Stats", body = [EnemyStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = TOO_MANY_REQUESTS, description = "ClickHouse read budget exhausted or too many requests in flight."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch enemy stats")
    ),
    tags = ["Players"],
    summary = "Enemy Stats",
    description = describe(
        "
This endpoint returns the enemy stats.

    ",
        clickhouse_budget::limits(),
    )
)]
pub(super) async fn enemy_stats(
    Path(AccountIdQuery { account_id }): Path<AccountIdQuery>,
    Query(query): Query<EnemyStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    ensure_not_protected(&state, &[account_id]).await?;
    let enemies = get_enemy_stats(&state.ch_client_ro, account_id, query).await?;
    // Filtered after the cached query so the cache entry stays independent of the protected list.
    let protected_users = protected_accounts(&state.pg_client).await?;
    Ok(Json(
        enemies
            .iter()
            .filter(|e| !protected_users.contains(&e.enemy_id))
            .cloned()
            .collect::<Vec<_>>(),
    ))
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn enemy_stats_build_query_is_valid_sql(
            account_id in any::<u32>(),
            query: EnemyStatsQuery,
        ) {
            assert_valid_sql(&build_query(account_id, &query));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_mode_filter_uses_opposing_teams() {
        let uri = "/7/enemy-stats?match_mode=unranked&game_mode=normal,street_brawl"
            .parse()
            .unwrap();
        let Query(query) = Query::<EnemyStatsQuery>::try_from_uri(&uri).unwrap();
        let sql = build_query(7, &query);
        assert!(sql.contains("match_mode = 'Unranked'"));
        assert!(sql.contains("game_mode IN (1, 4)"));
        assert!(sql.contains("p.2 != player.2"));
    }
}
