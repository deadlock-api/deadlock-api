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
    filter_protected_accounts, is_non_empty, join_filters, range_filters, round_timestamps,
};
use super::hero_pair_agg::{PairRequest, Pairs, pair_source};
use crate::context::AppState;
use crate::error::APIResult;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{
    comma_separated_deserialize_option, default_last_month_timestamp, default_true_option,
};
use crate::utils::sql::{cached_ch_query, having_clause, impl_match_info};

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(super) struct HeroCounterStatsQuery {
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
    /// Filter enemy players based on their net worth.
    min_enemy_networth: Option<u64>,
    /// Filter enemy players based on their net worth.
    max_enemy_networth: Option<u64>,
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
    /// When `true`, only considers matchups where both `hero_id` and `enemy_hero_id` were assigned to the same lane (e.g., both Mid Lane). When `false`, considers all matchups regardless of assigned lane.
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
    /// Only matchups where `hero_id`'s player started the match with this hero build selected. Matches without a
    /// processed demo record no build. See more: <https://api.deadlock-api.com/v1/analytics/hero-build-stats/{hero_id}>
    hero_build_id: Option<u64>,
}

impl_match_info!(HeroCounterStatsQuery);

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct HeroCounterStats {
    /// The ID of the hero. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    pub hero_id: u8,
    /// The ID of the opposing hero. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    pub enemy_hero_id: u8,
    /// The number of times `hero_id` won the match when facing `enemy_hero_id`.
    pub wins: u64,
    /// The total number of matches played between `hero_id` and `enemy_hero_id` that meet the filter criteria.
    pub matches_played: u64,
    /// The number of kills by `hero_id` when facing `enemy_hero_id`.
    kills: u64,
    /// The number of kills by `enemy_hero_id` when facing `hero_id`.
    enemy_kills: u64,
    /// The number of deaths by `hero_id` when facing `enemy_hero_id`.
    deaths: u64,
    /// The number of deaths by `enemy_hero_id` when facing `hero_id`.
    enemy_deaths: u64,
    /// The number of assists by `hero_id` when facing `enemy_hero_id`.
    assists: u64,
    /// The number of assists by `enemy_hero_id` when facing `hero_id`.
    enemy_assists: u64,
    /// The number of denies by `hero_id` when facing `enemy_hero_id`.
    denies: u64,
    /// The number of denies by `enemy_hero_id` when facing `hero_id`.
    enemy_denies: u64,
    /// The number of last hits by `hero_id` when facing `enemy_hero_id`.
    last_hits: u64,
    /// The number of last hits by `enemy_hero_id` when facing `hero_id`.
    enemy_last_hits: u64,
    /// The net worth of `hero_id` when facing `enemy_hero_id`.
    networth: u64,
    /// The net worth of `enemy_hero_id` when facing `hero_id`.
    enemy_networth: u64,
    /// The amount of objective damage dealt by `hero_id` when facing `enemy_hero_id`.
    obj_damage: u64,
    /// The amount of objective damage dealt by `enemy_hero_id` when facing `hero_id`.
    enemy_obj_damage: u64,
    /// The number of creeps killed by `hero_id` when facing `enemy_hero_id`.
    creeps: u64,
    /// The number of creeps killed by `enemy_hero_id` when facing `hero_id`.
    enemy_creeps: u64,
}

/// The match-level filters both sides apply as PREWHERE.
fn match_filters(query: &HeroCounterStatsQuery) -> String {
    let info_filters = query.match_info().build();
    let game_mode_filter = GameMode::sql_filter(query.game_mode.as_deref());
    let match_mode_filter = MatchMode::sql_filter(query.match_mode.as_deref());
    // Applied as PREWHERE: under FINAL, ClickHouse only moves sorting-key conditions there itself.
    // Duplicate (match_id, account_id) versions never differ in these match-level columns, so
    // filtering before FINAL keeps the same rows.
    let match_filters = format!("{match_mode_filter} AND {game_mode_filter}{info_filters}");
    // A build or account filter keeps few of p1's matches, but p2 would still FINAL-read the
    // whole window. Restricting both sides to the matches the filter can hold lets the match_id
    // key prune them (build: 5.8 -> 2.1 GB read, -55% CPU; account: -95% rows), with identical
    // results: the set is read without FINAL, so it is a superset of p1's matches.
    // Without a build filter the account's matches come from `player_match_stats` (sorted by
    // account) instead of the `match_player` account bloom filters, which the planner checks over
    // every granule of the window: identical results, -56% CPU, -35% wall.
    if query.hero_build_id.is_none() {
        #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
        let account_filters = PlayerFilters {
            account_id: query.account_id,
            account_ids: query.account_ids.as_deref(),
            ..Default::default()
        };
        if let Some(prefilter) = account_match_prefilter(
            account_filters,
            &MatchScope::new(
                query.match_mode.as_deref(),
                query.game_mode.as_deref(),
                query.match_info(),
            ),
        ) {
            return format!("{match_filters} AND {prefilter}");
        }
    }
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let selective_filters = PlayerFilters {
        account_id: query.account_id,
        account_ids: query.account_ids.as_deref(),
        hero_build_id: query.hero_build_id,
        ..Default::default()
    }
    .build();
    if selective_filters.is_empty() {
        return match_filters;
    }
    format!(
        "{match_filters} AND match_id IN (SELECT match_id FROM match_player PREWHERE \
         {match_filters} WHERE {})",
        selective_filters.join(" AND ")
    )
}

fn build_query(query: &HeroCounterStatsQuery) -> String {
    let match_filters = match_filters(query);
    let side_where = |filters: PlayerFilters<'_>| {
        format!(
            "team IN ('Team0', 'Team1'){}",
            join_filters(&filters.build())
        )
    };
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let p1_where = side_where(PlayerFilters {
        account_id: query.account_id,
        account_ids: query.account_ids.as_deref(),
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        hero_build_id: query.hero_build_id,
        ..Default::default()
    });
    let p2_where = side_where(PlayerFilters {
        min_networth: query.min_enemy_networth,
        max_networth: query.max_enemy_networth,
        ..Default::default()
    });
    let having_clause = having_clause(&range_filters(
        "matches_played",
        query.min_matches,
        query.max_matches,
    ));
    let join_keys = if query.same_lane_filter.unwrap_or(true) {
        "ON p1.match_id = p2.match_id AND p1.team != p2.team AND p1.assigned_lane = p2.assigned_lane"
    } else {
        "ON p1.match_id = p2.match_id AND p1.team != p2.team"
    };
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let needs_account_id = query.account_id.is_some() || query.account_ids.is_some();
    let p1_account_col = if needs_account_id { "account_id, " } else { "" };
    let p1_cols = format!(
        "match_id, team, assigned_lane, hero_id, {p1_account_col}won, kills, deaths, assists, denies, last_hits, net_worth, max_boss_damage, max_creep_kills"
    );
    let p2_cols = "match_id, team, assigned_lane, hero_id, kills, deaths, assists, denies, last_hits, net_worth, max_boss_damage, max_creep_kills";
    let pair_select = "
            p1.hero_id AS hero_id,
            p2.hero_id AS enemy_hero_id,
            p1.won AS won,
            p1.kills AS kills,
            p2.kills AS enemy_kills,
            p1.deaths AS deaths,
            p2.deaths AS enemy_deaths,
            p1.assists AS assists,
            p2.assists AS enemy_assists,
            p1.denies AS denies,
            p2.denies AS enemy_denies,
            p1.last_hits AS last_hits,
            p2.last_hits AS enemy_last_hits,
            p1.net_worth AS networth,
            p2.net_worth AS enemy_networth,
            p1.max_boss_damage AS obj_damage,
            p2.max_boss_damage AS enemy_obj_damage,
            p1.max_creep_kills AS creeps,
            p2.max_creep_kills AS enemy_creeps";
    format!(
        "
    SELECT hero_id,
           enemy_hero_id,
           SUM(won) AS wins,
           COUNT() AS matches_played,
           SUM(kills) AS kills,
           SUM(enemy_kills) AS enemy_kills,
           SUM(deaths) AS deaths,
           SUM(enemy_deaths) AS enemy_deaths,
           SUM(assists) AS assists,
           SUM(enemy_assists) AS enemy_assists,
           SUM(denies) AS denies,
           SUM(enemy_denies) AS enemy_denies,
           SUM(last_hits) AS last_hits,
           SUM(enemy_last_hits) AS enemy_last_hits,
           SUM(networth) AS networth,
           SUM(enemy_networth) AS enemy_networth,
           SUM(obj_damage) AS obj_damage,
           SUM(enemy_obj_damage) AS enemy_obj_damage,
           SUM(creeps) AS creeps,
           SUM(enemy_creeps) AS enemy_creeps
    FROM (
        SELECT {pair_select}
        FROM (SELECT {p1_cols} FROM match_player FINAL PREWHERE {match_filters} WHERE {p1_where}) p1
        INNER JOIN (SELECT {p2_cols} FROM match_player FINAL PREWHERE {match_filters} WHERE {p2_where}) p2 {join_keys}
    )
    GROUP BY hero_id, enemy_hero_id
    {having_clause}
    SETTINGS log_comment = 'hero_counters_stats', apply_patch_parts = 0, do_not_merge_across_partitions_select_final = 1
    "
    )
}

/// Builds a query against the hero-pair rollup when the request only filters on what its grain
/// covers (game mode, match mode, badge, time), else `None` (the caller then uses
/// [`build_query`]). Per-player filters (account, build, net worth), duration and match id need
/// `match_player`.
fn build_mv_query(query: &HeroCounterStatsQuery) -> Option<String> {
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let personalized = query.account_id.is_some()
        || is_non_empty(query.account_ids.as_deref())
        || query.hero_build_id.is_some();
    let unsupported_filter = query.min_networth.is_some()
        || query.max_networth.is_some()
        || query.min_enemy_networth.is_some()
        || query.max_enemy_networth.is_some()
        || query.min_duration_s.is_some()
        || query.max_duration_s.is_some()
        || query.min_match_id.is_some()
        || query.max_match_id.is_some();
    if personalized || unsupported_filter {
        return None;
    }
    let source = pair_source(&PairRequest {
        pairs: Pairs::Enemies,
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
    SELECT hero_id,
           other_hero_id AS enemy_hero_id,
           sum(wins) AS wins,
           sum(n_pairs) AS matches_played,
           sum(kills) AS kills,
           sum(other_kills) AS enemy_kills,
           sum(deaths) AS deaths,
           sum(other_deaths) AS enemy_deaths,
           sum(assists) AS assists,
           sum(other_assists) AS enemy_assists,
           sum(denies) AS denies,
           sum(other_denies) AS enemy_denies,
           sum(last_hits) AS last_hits,
           sum(other_last_hits) AS enemy_last_hits,
           sum(net_worth) AS networth,
           sum(other_net_worth) AS enemy_networth,
           sum(obj_damage) AS obj_damage,
           sum(other_obj_damage) AS enemy_obj_damage,
           sum(creeps) AS creeps,
           sum(other_creeps) AS enemy_creeps
    FROM {source}
    GROUP BY hero_id, enemy_hero_id
    {having_clause}
    SETTINGS log_comment = 'hero_counters_stats_mv', apply_patch_parts = 0, do_not_merge_across_partitions_select_final = 1
    "
    ))
}

cached_ch_query! {
    fn run_query(3600) -> Vec<HeroCounterStats>;
}

async fn get_hero_counter_stats(
    ch_client: &clickhouse::Client,
    mut query: HeroCounterStatsQuery,
) -> APIResult<Arc<Vec<HeroCounterStats>>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    let query = build_mv_query(&query).unwrap_or_else(|| build_query(&query));
    debug!(?query);
    Ok(run_query(ch_client, &query).await?)
}

#[utoipa::path(
    get,
    path = "/hero-counter-stats",
    params(HeroCounterStatsQuery),
    responses(
        (status = OK, description = "Hero Counter Stats", body = [HeroCounterStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch hero counter stats")
    ),
    tags = ["Analytics"],
    summary = "Hero Counter Stats",
    description = super::describe("
Retrieves hero-versus-hero matchup statistics based on historical match data.

This endpoint analyzes completed matches to calculate how often a specific hero (`hero_id`) wins against an enemy hero (`enemy_hero_id`) and the total number of times they have faced each other under the specified filter conditions.

Results are cached for **1 hour** based on the combination of query parameters provided. Subsequent identical requests within this timeframe will receive the cached response.

    ")
)]
pub(super) async fn hero_counters_stats(
    Query(mut query): Query<HeroCounterStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    filter_protected_accounts(&state, &mut query.account_ids, query.account_id).await?;
    get_hero_counter_stats(&state.ch_client_ro, query)
        .await
        .map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    #[test]
    fn match_filters_are_prewhere_under_final() {
        let sql = build_query(&HeroCounterStatsQuery {
            min_unix_timestamp: Some(1_786_147_200),
            min_networth: Some(1000),
            ..Default::default()
        });
        assert_valid_sql(&sql);
        assert_eq!(sql.matches("FINAL PREWHERE").count(), 2);
        for side in sql.split("FINAL PREWHERE").skip(1) {
            let (prewhere, where_clause) = side.split_once(" WHERE ").expect("PREWHERE then WHERE");
            assert!(prewhere.contains("start_time >= 1786147200"));
            assert!(where_clause.starts_with("team IN ('Team0', 'Team1')"));
        }
    }

    #[test]
    fn selective_player_filters_restrict_both_sides_to_their_matches() {
        let unfiltered = build_query(&HeroCounterStatsQuery::default());
        assert!(!unfiltered.contains("match_id IN"));

        let sql = build_query(&HeroCounterStatsQuery {
            hero_build_id: Some(426_058),
            min_networth: Some(1000),
            ..Default::default()
        });
        assert_valid_sql(&sql);
        assert_eq!(
            sql.matches("match_id IN (SELECT match_id FROM match_player PREWHERE")
                .count(),
            2
        );
        // The net-worth filter is not selective enough to pay for the extra scan.
        assert!(!sql.contains("WHERE hero_build_id = 426058 AND net_worth"));

        // An account alone is looked up on `player_match_stats`.
        let account = build_query(&HeroCounterStatsQuery {
            account_ids: Some(vec![42]),
            ..Default::default()
        });
        assert_valid_sql(&account);
        assert_eq!(
            account
                .matches("match_id IN (SELECT match_id FROM player_match_stats WHERE")
                .count(),
            2
        );
        assert!(!account.contains("SELECT match_id FROM match_player"));
    }
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::{assert_valid_sql, dump_sql};

    #[test]
    fn sql_dump() {
        dump_sql("hero_counters_stats", |q: &HeroCounterStatsQuery| {
            [Some(build_query(q)), build_mv_query(q)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(
                    "
",
                )
        });
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn hero_counters_stats_build_query_is_valid_sql(query: HeroCounterStatsQuery) {
            assert_valid_sql(&build_query(&query));
        }
    }
}
