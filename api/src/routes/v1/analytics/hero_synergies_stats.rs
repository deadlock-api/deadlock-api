use axum::Json;
use axum::extract::State;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::debug;
use utoipa::{IntoParams, ToSchema};

use super::common_filters::{
    MatchScope, PlayerFilters, account_match_prefilter, default_min_matches_u64,
    filter_protected_accounts, is_non_empty, range_filters, round_timestamps, with_legacy_id,
};
use super::hero_pair_agg::{PairRequest, Pairs, pair_source};
use crate::context::AppState;
use crate::error::APIResult;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{
    comma_separated_deserialize_option, default_last_month_timestamp, default_true_option,
};
use crate::utils::sql::{
    DURATION_COLUMN, cached_ch_query, having_clause, id_list, impl_match_info,
};

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(super) struct HeroSynergyStatsQuery {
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
    /// When `true`, only considers matchups where both `hero_id1` and `hero_id2` were assigned to the same lane (e.g., both Mid Lane). When `false`, considers all matchups regardless of assigned lane.
    #[serde(default = "default_true_option")]
    #[param(default = true)]
    same_lane_filter: Option<bool>,
    /// The minimum number of matches played for a hero combination to be included in the response.
    #[serde(default = "default_min_matches_u64")]
    #[param(minimum = 1, default = 20)]
    min_matches: Option<u64>,
    /// The maximum number of matches played for a hero combination to be included in the response.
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
}

impl_match_info!(HeroSynergyStatsQuery);

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct HeroSynergyStats {
    /// The ID of the first hero in the pair.
    pub hero_id1: u8,
    /// The ID of the second hero in the pair.
    pub hero_id2: u8,
    /// The number of times the team won when both `hero_id1` and `hero_id2` were on the same team.
    pub wins: u64,
    /// The total number of matches played where `hero_id1` and `hero_id2` were on the same team, meeting the filter criteria.
    pub matches_played: u64,
    /// The number of kills by `hero_id1` when playing with `hero_id2`.
    pub kills1: u64,
    /// The number of kills by `hero_id2` when playing with `hero_id1`.
    pub kills2: u64,
    /// The number of deaths by `hero_id1` when playing with `hero_id2`.
    pub deaths1: u64,
    /// The number of deaths by `hero_id2` when playing with `hero_id1`.
    pub deaths2: u64,
    /// The number of assists by `hero_id1` when playing with `hero_id2`.
    pub assists1: u64,
    /// The number of assists by `hero_id2` when playing with `hero_id1`.
    pub assists2: u64,
    /// The number of denies by `hero_id1` when playing with `hero_id2`.
    pub denies1: u64,
    /// The number of denies by `hero_id2` when playing with `hero_id1`.
    pub denies2: u64,
    /// The number of last hits by `hero_id1` when playing with `hero_id2`.
    pub last_hits1: u64,
    /// The number of last hits by `hero_id2` when playing with `hero_id1`.
    pub last_hits2: u64,
    /// The net worth of `hero_id1` when playing with `hero_id2`.
    pub networth1: u64,
    /// The net worth of `hero_id2` when playing with `hero_id1`.
    pub networth2: u64,
    /// The amount of objective damage dealt by `hero_id1` when playing with `hero_id2`.
    pub obj_damage1: u64,
    /// The amount of objective damage dealt by `hero_id2` when playing with `hero_id1`.
    pub obj_damage2: u64,
    /// The number of creeps killed by `hero_id1` when playing with `hero_id2`.
    pub creeps1: u64,
    /// The number of creeps killed by `hero_id2` when playing with `hero_id1`.
    pub creeps2: u64,
}

fn build_query(query: &HeroSynergyStatsQuery) -> String {
    // Single-pass strategy: read each filtered match_player row once, group all
    // teammates per (match_id, team[, assigned_lane]) into a tuple array, then
    // enumerate ordered hero pairs via ARRAY JOIN. This avoids the self-JOIN's
    // wide right-side scan and 4.6 GB hash table.
    //
    // Tuple layout for each player (positions used by the SELECT below):
    //   1: hero_id, 2: won, 3: kills, 4: deaths, 5: assists, 6: denies,
    //   7: last_hits, 8: net_worth, 9: max_boss_damage, 10: max_creep_kills,
    //   11: account_id, appended only when an account filter needs it
    // FINAL dedups re-ingested (match_id, account_id) rows, which would otherwise add their pairs
    // twice. Under FINAL, ClickHouse only moves sorting-key conditions to PREWHERE itself, so the
    // match-level filters go there explicitly. Duplicate versions never differ in these columns,
    // so filtering before FINAL keeps the same rows.
    let mut prewhere_filters = vec![
        MatchMode::sql_filter(query.match_mode.as_deref()),
        GameMode::sql_filter(query.game_mode.as_deref()),
    ];
    prewhere_filters.extend(query.match_info().predicates("", DURATION_COLUMN));
    // A pair is kept when a filtered account played either of its heroes: `(p.1).1 < (p.2).1`
    // orders each pair by hero id, so filtering only `p.1` would drop every pair where the
    // account had the higher hero id.
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let account_ids = with_legacy_id(query.account_ids.as_deref(), query.account_id);
    // Only the account's matches can hold such a pair: their ids come from `player_match_stats`
    // (sorted by account), so the match_id key prunes the window instead of grouping every match
    // in it (1-2 GB read for one account). Whole matches stay, so every teammate is still paired.
    if let Some(prefilter) = account_match_prefilter(
        PlayerFilters {
            account_ids: Some(account_ids.as_slice()),
            ..Default::default()
        },
        &MatchScope::new(
            query.match_mode.as_deref(),
            query.game_mode.as_deref(),
            query.match_info(),
        ),
    ) {
        prewhere_filters.push(prefilter);
    }
    let prewhere_clause = prewhere_filters.join(" AND ");
    let mut where_filters = vec!["team IN ('Team0', 'Team1')".to_owned()];
    // net_worth is per-player; pre-filtering before the group has the same effect
    // as the original symmetric (p1 AND p2) join filter.
    where_filters.extend(range_filters(
        "net_worth",
        query.min_networth,
        query.max_networth,
    ));
    let where_clause = where_filters.join(" AND ");

    let account_col = if account_ids.is_empty() {
        ""
    } else {
        ",\n                   account_id"
    };

    let mut pair_filters = vec!["(p.1).1 < (p.2).1".to_owned()];
    if !account_ids.is_empty() {
        let ids = id_list(&account_ids);
        pair_filters.push(format!("((p.1).11 IN ({ids}) OR (p.2).11 IN ({ids}))"));
    }
    let pair_predicate = pair_filters.join(" AND ");

    let group_keys = if query.same_lane_filter.unwrap_or(true) {
        "match_id, team, assigned_lane"
    } else {
        "match_id, team"
    };

    let having_clause = having_clause(&range_filters(
        "matches_played",
        query.min_matches,
        query.max_matches,
    ));
    format!(
        "
    SELECT (pair.1).1 AS hero_id1,
           (pair.2).1 AS hero_id2,
           SUM((pair.1).2) AS wins,
           COUNT() AS matches_played,
           SUM((pair.1).3) AS kills1,
           SUM((pair.2).3) AS kills2,
           SUM((pair.1).4) AS deaths1,
           SUM((pair.2).4) AS deaths2,
           SUM((pair.1).5) AS assists1,
           SUM((pair.2).5) AS assists2,
           SUM((pair.1).6) AS denies1,
           SUM((pair.2).6) AS denies2,
           SUM((pair.1).7) AS last_hits1,
           SUM((pair.2).7) AS last_hits2,
           SUM((pair.1).8) AS networth1,
           SUM((pair.2).8) AS networth2,
           SUM((pair.1).9) AS obj_damage1,
           SUM((pair.2).9) AS obj_damage2,
           SUM((pair.1).10) AS creeps1,
           SUM((pair.2).10) AS creeps2
    FROM (
        SELECT groupArray((
                   hero_id, toUInt32(won), kills, deaths, assists, denies,
                   last_hits, net_worth, max_boss_damage, max_creep_kills{account_col}
               )) AS arr
        FROM match_player FINAL
        PREWHERE {prewhere_clause}
        WHERE {where_clause}
        GROUP BY {group_keys}
    )
    ARRAY JOIN
        arrayFilter(
            p -> {pair_predicate},
            arrayFlatten(arrayMap(x -> arrayMap(y -> (x, y), arr), arr))
        ) AS pair
    GROUP BY hero_id1, hero_id2
    {having_clause}
    SETTINGS log_comment = 'hero_synergies_stats', apply_patch_parts = 0
    "
    )
}

/// Builds a query against the hero-pair rollup when the request only filters on what its grain
/// covers (game mode, match mode, badge, time), else `None` (the caller then uses
/// [`build_query`]). Account, net worth, duration and match id filters need `match_player`.
fn build_mv_query(query: &HeroSynergyStatsQuery) -> Option<String> {
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let personalized = query.account_id.is_some() || is_non_empty(query.account_ids.as_deref());
    let unsupported_filter = query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some();
    if personalized || unsupported_filter {
        return None;
    }
    let source = pair_source(&PairRequest {
        pairs: Pairs::Allies,
        game_mode: query.game_mode.as_deref(),
        match_mode: query.match_mode.as_deref(),
        min_unix_timestamp: query.min_unix_timestamp,
        max_unix_timestamp: query.max_unix_timestamp,
        min_average_badge: query.min_average_badge,
        max_average_badge: query.max_average_badge,
        same_lane: query.same_lane_filter.unwrap_or(true),
    })?;
    let having_clause = having_clause(&range_filters(
        "matches_played",
        query.min_matches,
        query.max_matches,
    ));
    Some(format!(
        "
    SELECT hero_id AS hero_id1,
           other_hero_id AS hero_id2,
           sum(wins) AS wins,
           sum(n_pairs) AS matches_played,
           sum(kills) AS kills1,
           sum(other_kills) AS kills2,
           sum(deaths) AS deaths1,
           sum(other_deaths) AS deaths2,
           sum(assists) AS assists1,
           sum(other_assists) AS assists2,
           sum(denies) AS denies1,
           sum(other_denies) AS denies2,
           sum(last_hits) AS last_hits1,
           sum(other_last_hits) AS last_hits2,
           sum(net_worth) AS networth1,
           sum(other_net_worth) AS networth2,
           sum(obj_damage) AS obj_damage1,
           sum(other_obj_damage) AS obj_damage2,
           sum(creeps) AS creeps1,
           sum(other_creeps) AS creeps2
    FROM {source}
    GROUP BY hero_id1, hero_id2
    {having_clause}
    SETTINGS log_comment = 'hero_synergies_stats_mv', apply_patch_parts = 0, do_not_merge_across_partitions_select_final = 1
    "
    ))
}

cached_ch_query! {
    fn run_query(3600) -> Vec<HeroSynergyStats>;
}

async fn get_hero_synergy_stats(
    ch_client: &clickhouse::Client,
    mut query: HeroSynergyStatsQuery,
) -> APIResult<Arc<Vec<HeroSynergyStats>>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    let query = build_mv_query(&query).unwrap_or_else(|| build_query(&query));
    debug!(?query);
    Ok(run_query(ch_client, &query).await?)
}

#[utoipa::path(
    get,
    path = "/hero-synergy-stats",
    params(HeroSynergyStatsQuery),
    responses(
        (status = OK, description = "Hero Synergy Stats", body = [HeroSynergyStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch hero synergy stats")
    ),
    tags = ["Analytics"],
    summary = "Hero Synergy Stats",
    description = super::describe("
Retrieves hero pair synergy statistics based on historical match data.

This endpoint analyzes completed matches to calculate how often a specific pair of heroes (`hero_id1` and `hero_id2`) won when playing *together on the same team*, and the total number of times they have played together under the specified filter conditions.

Results are cached for **1 hour** based on the combination of query parameters provided. Subsequent identical requests within this timeframe will receive the cached response.

    ")
)]
pub(super) async fn hero_synergies_stats(
    Query(mut query): Query<HeroSynergyStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    filter_protected_accounts(&state, &mut query.account_ids, query.account_id).await?;
    get_hero_synergy_stats(&state.ch_client_ro, query)
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_filter_keeps_pairs_on_either_side() {
        let query = HeroSynergyStatsQuery {
            account_ids: Some(vec![7]),
            ..Default::default()
        };
        assert!(build_query(&query).contains("(p.2).11 IN (7)"));
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn hero_synergies_stats_build_query_is_valid_sql(query: HeroSynergyStatsQuery) {
            assert_valid_sql(&build_query(&query));
        }
    }
}
