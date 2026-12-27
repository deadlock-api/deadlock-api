use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::debug;
use utoipa::{IntoParams, ToSchema};

use super::common_filters::{
    MatchScope, PREFER_V5_PROJECTION, PlayerFilters, account_match_prefilter,
    filter_protected_accounts, round_timestamps,
};
use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::routes::v1::analytics::scoreboard_types::ScoreboardQuerySortBy;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{comma_separated_deserialize_option, default_last_month_timestamp};
use crate::utils::sql::{cached_ch_query, impl_match_info};
use crate::utils::types::SortDirectionDesc;

#[derive(Eq, Hash, PartialEq, Debug, Clone, Deserialize, IntoParams, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(super) struct HeroScoreboardQuery {
    /// The field to sort by.
    #[param(inline)]
    sort_by: ScoreboardQuerySortBy,
    /// The direction to sort heroes in.
    #[serde(default)]
    #[param(inline)]
    sort_direction: SortDirectionDesc,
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
    /// Filter by min number of matches played.
    min_matches: Option<u32>,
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
}

impl_match_info!(HeroScoreboardQuery);

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct HeroEntry {
    rank: u64,
    /// See more: <https://api.deadlock-api.com/v1/assets/heroes>
    hero_id: u8,
    pub value: f64,
    pub matches: u64,
}

fn build_query(query: &HeroScoreboardQuery) -> String {
    let scope = MatchScope::new(
        query.match_mode.as_deref(),
        query.game_mode.as_deref(),
        query.match_info(),
    );
    let mut player_filters = vec![scope.sql()];
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let player_filter_inputs = PlayerFilters {
        account_id: query.account_id,
        account_ids: query.account_ids.as_deref(),
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        ..Default::default()
    };
    player_filters.extend(player_filter_inputs.build());
    // An account's matches from `player_match_stats` (sorted by account) instead of the
    // `match_player` account bloom filters, which are checked over every granule of the window.
    player_filters.extend(account_match_prefilter(player_filter_inputs, &scope));
    let player_filters = player_filters.join(" AND ");
    // A hero has one row per pick: `count()` is exact where `uniq(match_id)` is approximate past
    // 65,536 matches (every hero's), and it never reads `match_id` (~6x less CPU all-time). It
    // counts both picks of a mirror match, like `/hero-stats`, and relies on duplicate
    // `ReplacingMergeTree` rows being merged away (none in 3 days measured on 2026-10-20).
    let player_having = query.min_matches.map_or_else(String::new, |min_matches| {
        format!("HAVING count() >= {min_matches}")
    });
    let value = match query.sort_by {
        ScoreboardQuerySortBy::Matches => "count()".to_owned(),
        sort_by => sort_by.get_select_clause(),
    };
    // No `optimize_use_projections = 0`: with skip indexes evaluated at planning time
    // (`use_skip_indexes_on_data_read = 0` on the clients) the planner picks the hero-led
    // projection only when it prunes better. Measured on production shapes: identical results,
    // 55% of the CPU and 57% of the wall time.
    format!(
        "
SELECT rowNumberInAllBlocks() + 1 as rank, hero_id, toFloat64({value}) as value, count() as matches
FROM match_player
WHERE {player_filters}
GROUP BY hero_id
{player_having}
ORDER BY value {}
SETTINGS log_comment = 'hero_scoreboard', apply_patch_parts = 0, max_threads = 32{PREFER_V5_PROJECTION}
    ",
        query.sort_direction,
    )
}

cached_ch_query! {
    fn run_query(3600) -> Vec<HeroEntry>;
}

async fn get_hero_scoreboard(
    ch_client: &clickhouse::Client,
    mut query: HeroScoreboardQuery,
) -> APIResult<Arc<Vec<HeroEntry>>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    let query = build_query(&query);
    debug!(?query);
    Ok(run_query(ch_client, &query).await?)
}

#[utoipa::path(
    get,
    path = "/heroes",
    params(HeroScoreboardQuery),
    responses(
        (status = OK, description = "Hero Scoreboard", body = [HeroEntry]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch hero scoreboard")
    ),
    tags = ["Analytics"],
    summary = "Hero Scoreboard",
    description = super::describe("
This endpoint returns the hero scoreboard.

    ")
)]
pub(super) async fn hero_scoreboard(
    Query(mut query): Query<HeroScoreboardQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    if query.sort_by.is_rank_sort() {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            format!(
                "sort_by={} is only supported by the player scoreboard",
                query.sort_by
            ),
        ));
    }
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    filter_protected_accounts(&state, &mut query.account_ids, query.account_id).await?;
    get_hero_scoreboard(&state.ch_client_ro, query)
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    #[test]
    fn buff_sort_aggregates_permanent_pickups() {
        let sql = build_query(&HeroScoreboardQuery {
            sort_by: ScoreboardQuerySortBy::AvgPermanentBuffsPerMatch,
            min_unix_timestamp: Some(1_790_121_600),
            ..Default::default()
        });
        assert_valid_sql(&sql);
        assert!(sql.contains("toFloat64(avg(permanent_buffs)) as value"));
        assert!(!sql.contains("optimize_use_projections"));
    }

    #[test]
    fn match_counts_are_exact_row_counts() {
        for sort_by in [
            ScoreboardQuerySortBy::Matches,
            ScoreboardQuerySortBy::Winrate,
        ] {
            let sql = build_query(&HeroScoreboardQuery {
                sort_by,
                min_matches: Some(10),
                ..Default::default()
            });
            assert_valid_sql(&sql);
            assert!(!sql.contains("uniq"));
            assert!(sql.contains("count() as matches"));
            assert!(sql.contains("HAVING count() >= 10"));
        }
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::{assert_valid_sql, dump_sql};

    #[test]
    fn sql_dump() {
        dump_sql("hero_scoreboard", build_query);
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn hero_scoreboard_build_query_is_valid_sql(query: HeroScoreboardQuery) {
            assert_valid_sql(&build_query(&query));
        }
    }
}
