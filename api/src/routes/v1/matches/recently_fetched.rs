use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use cached::macros::cached;
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::context::AppState;
use crate::error::APIResult;
use crate::services::ch_cost::TrackedQuery as _;
use crate::services::protected_accounts::protected_accounts;
use crate::services::rate_limiter::{DOCUMENTED_DEFAULT, describe};

#[derive(Debug, Clone, Row, Deserialize)]
struct ClickhouseMatchInfoRow {
    match_id: u64,
    start_time: u32,
    duration_s: u32,
    match_mode: i8,
    game_mode: i8,
    average_badge_team0: Option<u32>,
    average_badge_team1: Option<u32>,
    average_badge: Option<u32>,
    player_account_ids: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct MatchPlayer {
    account_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
struct ClickhouseMatchInfo {
    match_id: u64,
    start_time: u32,
    duration_s: u32,
    match_mode: i8,
    game_mode: i8,
    /// See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[serde(default)]
    #[deprecated(
        since = "0.1.0",
        note = "Valve stopped sending per-team averages on 2026-07-30; use `average_badge` instead."
    )]
    average_badge_team0: Option<u32>,
    /// See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[serde(default)]
    #[deprecated(
        since = "0.1.0",
        note = "Valve stopped sending per-team averages on 2026-07-30; use `average_badge` instead."
    )]
    average_badge_team1: Option<u32>,
    /// See more: <https://api.deadlock-api.com/v1/assets/ranks>
    #[serde(default)]
    average_badge: Option<u32>,
    players: Vec<MatchPlayer>,
}

impl From<ClickhouseMatchInfoRow> for ClickhouseMatchInfo {
    fn from(row: ClickhouseMatchInfoRow) -> Self {
        #[expect(
            deprecated,
            reason = "still fills the deprecated per-team badge response fields"
        )]
        Self {
            match_id: row.match_id,
            start_time: row.start_time,
            duration_s: row.duration_s,
            match_mode: row.match_mode,
            game_mode: row.game_mode,
            average_badge_team0: row.average_badge_team0,
            average_badge_team1: row.average_badge_team1,
            average_badge: row.average_badge,
            players: row
                .player_account_ids
                .into_iter()
                .map(|account_id| MatchPlayer { account_id })
                .collect(),
        }
    }
}

#[cached(ttl_secs = 60, convert = "{ 0 }", key = "u8", sync_writes = "default")]
async fn get_recently_fetched_matches(
    ch_client: &clickhouse::Client,
) -> clickhouse::error::Result<Arc<Vec<ClickhouseMatchInfo>>> {
    // optimize_aggregation_in_order: the GROUP BY match_id matches the sort key, so
    // in-order aggregation replaces the hash aggregation (benchmarked 221ms -> 119ms,
    // -75% CPU). Only right for this query's shape; it times out on unsorted GROUP BYs.
    let query = "
    SELECT match_id,
        any(start_time) AS start_time,
        any(duration_s) AS duration_s,
        any(match_mode) AS match_mode,
        any(game_mode) AS game_mode,
        any(average_badge_team0) AS average_badge_team0,
        any(average_badge_team1) AS average_badge_team1,
        any(average_badge) AS average_badge,
        groupUniqArray(account_id) AS player_account_ids
    FROM match_player
    WHERE match_player.created_at > now() - 600 AND match_player.match_mode IN ('Ranked', 'Unranked')
    GROUP BY match_id
    ORDER BY max(match_player.created_at) DESC
    SETTINGS log_comment = 'recently_fetched', apply_patch_parts = 0, optimize_aggregation_in_order = 1
    ";
    let rows: Vec<ClickhouseMatchInfoRow> = ch_client.query(query).fetch_all_tracked().await?;
    Ok(Arc::new(rows.into_iter().map(Into::into).collect()))
}

#[utoipa::path(
    get,
    path = "/recently-fetched",
    responses(
        (status = OK, description = "Recently fetched match info", body = [ClickhouseMatchInfo]),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch recently fetched matches")
    ),
    tags = ["Matches"],
    summary = "Recently Fetched",
    description = describe(
        "
This endpoint returns the matches (match info with player account ids) that have been fetched within the last 10 minutes.

Players who opted out of tracking have an `account_id` of 0.

    ",
        DOCUMENTED_DEFAULT,
    )
)]
pub(super) async fn recently_fetched(
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    let matches = get_recently_fetched_matches(&state.ch_client_ro).await?;
    // Masked after the cached query so the cache entry stays independent of the protected list.
    let protected = protected_accounts(&state.pg_client).await?;
    let mut matches = matches.as_ref().clone();
    for player in matches.iter_mut().flat_map(|m| &mut m.players) {
        if protected.contains(&player.account_id) {
            player.account_id = 0;
        }
    }
    Ok(Json(matches))
}
