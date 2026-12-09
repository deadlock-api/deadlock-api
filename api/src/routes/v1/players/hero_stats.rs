use crate::utils::sql::{DURATION_COLUMN, MatchInfoFilters, id_list, impl_match_info};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use clickhouse_utils::{BatchQueryGrouped, ClickhouseBatcherGrouped};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::services::clickhouse_budget;
use crate::services::protected_accounts::{ensure_not_protected, without_protected};
use crate::services::rate_limiter::describe;
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::comma_separated_deserialize_option;
use crate::utils::types::AccountIdQuery;

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(crate) struct HeroStatsQuery {
    /// Comma separated list of account ids, in `SteamID3` or `SteamID64` format.
    #[param(inline, min_items = 1, max_items = 1000)]
    #[serde(deserialize_with = "steam_id::de::account_ids")]
    pub(crate) account_ids: Vec<u32>,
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
}

impl_match_info!(HeroStatsQuery);

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct HeroStats {
    account_id: u32,
    /// See more: <https://api.deadlock-api.com/v1/assets/heroes>
    pub hero_id: u8,
    matches_played: u64,
    last_played: u32,
    time_played: u64,
    wins: u64,
    ending_level: f64,
    kills: u64,
    deaths: u64,
    assists: u64,
    total_player_damage: u64,
    total_player_damage_taken: u64,
    total_boss_damage: u64,
    total_creep_damage: u64,
    total_neutral_damage: u64,
    denies_per_match: f64,
    kills_per_min: f64,
    deaths_per_min: f64,
    assists_per_min: f64,
    denies_per_min: f64,
    networth_per_min: f64,
    last_hits_per_min: f64,
    damage_per_min: f64,
    damage_per_soul: f64,
    damage_mitigated_per_min: f64,
    damage_taken_per_min: f64,
    damage_taken_per_soul: f64,
    creeps_per_min: f64,
    obj_damage_per_min: f64,
    obj_damage_per_soul: f64,
    accuracy: f64,
    crit_shot_rate: f64,
    /// Matches by the MVP rank Valve awarded the player: index 0 is rank 1 (MVP), index 1 is
    /// rank 2, index 2 is rank 3. Only the top three players of a match get a rank.
    mvp_rank_counts: Vec<u64>,
    /// Matches played since Valve started reporting MVP ranks (2026-01-06). Divide
    /// `mvp_rank_counts` by this, not by `matches_played`, when the time range reaches
    /// further back.
    mvp_rated_matches: u64,
    matches: Vec<u64>,
    /// Permanent buff (power-up) pickups over the `permanent_buff_matches` matches. Buff
    /// types: <https://api.deadlock-api.com/v1/assets/misc-entities>
    permanent_buffs: u64,
    /// Matches that carry buff pickup counts. Only matches ingested since build 6712 (late
    /// September 2026) have them here, so divide by this rather than `matches_played`.
    permanent_buff_matches: u64,
    /// Permanent buff pickups per minute over the `permanent_buff_matches` matches, `null`
    /// without any.
    permanent_buffs_per_min: Option<f64>,
    /// Average game time (seconds) of the first permanent buff pickup, over matches with
    /// pickup timings (build 6712+, at least one permanent pickup), `null` without any.
    avg_first_permanent_buff_time_s: Option<f64>,
}

/// First match with MVP ranks. Every match from this id on carries them.
const MVP_RANK_SINCE_MATCH_ID: u64 = 50_367_982;

/// Threads for the hero stats read. A batch of 12 accounts touches ~150 granules of 1024 rows
/// spread over every part, and each granule read decompresses a whole 64 KB block per column,
/// so the client default of 16 threads decompresses the same blocks several times over.
/// Replayed on distinct production batches (n=30 per shape, paired): 4 threads cut CPU by 15-38%
/// and peak memory by 14-46%. Uncontended wall rose by 35-50 ms on two of the four shapes, but
/// this endpoint's tail is CPU contention. Two threads saved more CPU but added up to 78% wall.
const MAX_THREADS: u8 = 4;

#[expect(
    clippy::too_many_lines,
    reason = "one linear query builder reads clearer than split helpers"
)]
fn build_query(query: &HeroStatsQuery) -> String {
    let account_ids = id_list(&query.account_ids);
    let hero_ids_in = query.hero_ids.as_ref().map(|heroes| id_list(heroes));

    let mut mp_filters = vec![
        format!("account_id IN ({account_ids})"),
        MatchMode::sql_filter(query.match_mode.as_deref()),
        GameMode::sql_filter(query.game_mode.as_deref()),
        "net_worth > 0".to_owned(),
        "duration_s > 0".to_owned(),
    ];
    if let Some(ref ids) = hero_ids_in {
        mp_filters.push(format!("hero_id IN ({ids})"));
    }
    // Time and id bounds go on the inner read; duration and badge on the outer one below.
    let match_info = query.match_info();
    mp_filters.extend(
        MatchInfoFilters {
            min_average_badge: None,
            max_average_badge: None,
            min_duration_s: None,
            max_duration_s: None,
            ..match_info
        }
        .predicates("", DURATION_COLUMN),
    );
    if let Some(min_networth) = query.min_networth {
        mp_filters.push(format!("net_worth >= {min_networth}"));
    }
    if let Some(max_networth) = query.max_networth {
        mp_filters.push(format!("net_worth <= {max_networth}"));
    }
    let mp_where = mp_filters.join(" AND ");
    // PREWHERE: under FINAL, ClickHouse only moves sorting-key conditions there itself, so the
    // other filters would run after reading every column. Duplicate versions of a row never
    // differ in the filtered columns (checked 2026-10-04), so filtering before FINAL keeps the
    // same rows.

    let outer_filters = MatchInfoFilters {
        min_unix_timestamp: None,
        max_unix_timestamp: None,
        min_match_id: None,
        max_match_id: None,
        ..match_info
    }
    .predicates("", DURATION_COLUMN);
    let outer_where = if outer_filters.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", outer_filters.join(" AND "))
    };

    format!(
        "
    WITH mp AS (
        SELECT account_id, match_id, hero_id, won, kills, deaths, assists, denies,
               net_worth, last_hits, max_level, max_player_damage, max_player_damage_taken,
               max_damage_mitigated, max_creep_kills, max_boss_damage, max_creep_damage,
               max_neutral_damage, max_shots_hit, max_shots_missed,
               max_hero_bullets_hit, max_hero_bullets_hit_crit,
               duration_s, start_time, average_badge, mvp_rank,
               permanent_buffs AS pb, first_permanent_buff_time_s AS first_pb_time_s
        FROM player_match_stats FINAL
        PREWHERE {mp_where}
    )
    SELECT
        account_id,
        hero_id,
        COUNT() AS matches_played,
        max(start_time) AS last_played,
        sum(duration_s) AS time_played,
        countIf(won) AS wins,
        avg(max_level) AS ending_level,
        sum(kills) AS kills,
        sum(deaths) AS deaths,
        sum(assists) AS assists,
        sum(max_player_damage) AS total_player_damage,
        sum(max_player_damage_taken) AS total_player_damage_taken,
        sum(max_boss_damage) AS total_boss_damage,
        sum(max_creep_damage) AS total_creep_damage,
        sum(max_neutral_damage) AS total_neutral_damage,
        avg(denies) AS denies_per_match,
        60 * sum(mp.kills) / sum(duration_s) AS kills_per_min,
        60 * sum(mp.deaths) / sum(duration_s) AS deaths_per_min,
        60 * sum(mp.assists) / sum(duration_s) AS assists_per_min,
        60 * sum(denies) / sum(duration_s) AS denies_per_min,
        60 * sum(net_worth) / sum(duration_s) AS networth_per_min,
        60 * sum(last_hits) / sum(duration_s) AS last_hits_per_min,
        60 * sum(max_player_damage) / sum(duration_s) AS damage_per_min,
        sum(max_player_damage) / sum(net_worth) AS damage_per_soul,
        60 * sum(max_damage_mitigated) / sum(duration_s) AS damage_mitigated_per_min,
        60 * sum(max_player_damage_taken) / sum(duration_s) AS damage_taken_per_min,
        sum(max_player_damage_taken) / sum(net_worth) AS damage_taken_per_soul,
        60 * sum(max_creep_kills) / sum(duration_s) AS creeps_per_min,
        60 * sum(max_boss_damage) / sum(duration_s) AS obj_damage_per_min,
        sum(max_boss_damage) / sum(net_worth) AS obj_damage_per_soul,
        sumIf(max_shots_hit / (max_shots_hit + max_shots_missed), max_shots_hit + \
         max_shots_missed > 0)
            / greatest(1, countIf(max_shots_hit + max_shots_missed > 0)) AS accuracy,
        sumIf(max_hero_bullets_hit_crit / max_hero_bullets_hit, max_hero_bullets_hit > 0)
            / greatest(1, countIf(max_hero_bullets_hit > 0)) AS crit_shot_rate,
        [countIf(mvp_rank = 1), countIf(mvp_rank = 2), countIf(mvp_rank = 3)] AS mvp_rank_counts,
        countIf(match_id >= {MVP_RANK_SINCE_MATCH_ID}) AS mvp_rated_matches,
        groupUniqArray(match_id) as matches,
        toUInt64(sum(ifNull(pb, 0))) AS permanent_buffs,
        count(pb) AS permanent_buff_matches,
        if(permanent_buff_matches = 0, NULL,
           60 * sum(ifNull(pb, 0)) / greatest(1, sumIf(duration_s, pb IS NOT NULL))) AS permanent_buffs_per_min,
        avg(first_pb_time_s) AS avg_first_permanent_buff_time_s
    FROM mp
    {outer_where}
    GROUP BY account_id, hero_id
    ORDER BY account_id, hero_id
    SETTINGS log_comment = 'player_hero_stats', max_threads = {MAX_THREADS}
    "
    )
}

pub(crate) struct PlayerHeroStatsQuery;

impl BatchQueryGrouped for PlayerHeroStatsQuery {
    type Key = u32;
    type Group = HeroStatsQuery;
    type Value = HeroStats;

    fn build_query(group: &HeroStatsQuery, keys: &[u32]) -> String {
        let mut query = group.clone();
        query.account_ids = keys.to_vec();
        build_query(&query)
    }

    fn key_of(value: &HeroStats) -> u32 {
        value.account_id
    }
}

pub(crate) type PlayerHeroStatsBatcher = ClickhouseBatcherGrouped<PlayerHeroStatsQuery>;

async fn get_hero_stats(
    batcher: &PlayerHeroStatsBatcher,
    mut query: HeroStatsQuery,
) -> APIResult<Vec<HeroStats>> {
    if query.account_ids.is_empty() {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "No account IDs provided.",
        ));
    }
    if query.account_ids.len() > 1000 {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "Too many account IDs provided.",
        ));
    }
    let account_ids = core::mem::take(&mut query.account_ids);
    Ok(batcher.load_many(&query, &account_ids).await?)
}

#[utoipa::path(
    get,
    path = "/hero-stats",
    params(HeroStatsQuery),
    responses(
        (status = OK, description = "Hero Stats", body = [HeroStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = TOO_MANY_REQUESTS, description = "ClickHouse read budget exhausted or too many requests in flight."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch hero stats")
    ),
    tags = ["Players"],
    summary = "Hero Stats",
    description = describe(
        "
This endpoint returns statistics for each hero played by a given player account.

    ",
        clickhouse_budget::limits(),
    )
)]
pub(super) async fn player_hero_stats(
    Query(mut query): Query<HeroStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    let requested = core::mem::take(&mut query.account_ids);
    query.account_ids = without_protected(&state, requested.iter().copied()).await?;
    if !requested.is_empty() && query.account_ids.is_empty() {
        return Err(APIError::protected_user());
    }
    get_hero_stats(&state.batchers.player_hero_stats, query)
        .await
        .map(Json)
}

#[derive(Debug, Clone, Deserialize, IntoParams, Eq, PartialEq, Hash, Default)]
pub(crate) struct HeroStatsQueryOld {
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
}

pub(crate) async fn hero_stats_single(
    Path(AccountIdQuery { account_id }): Path<AccountIdQuery>,
    Query(query): Query<HeroStatsQueryOld>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    ensure_not_protected(&state, &[account_id]).await?;
    let query = HeroStatsQuery {
        account_ids: vec![account_id],
        min_unix_timestamp: query.min_unix_timestamp,
        max_unix_timestamp: query.max_unix_timestamp,
        min_duration_s: query.min_duration_s,
        max_duration_s: query.max_duration_s,
        min_networth: query.min_networth,
        max_networth: query.max_networth,
        min_average_badge: query.min_average_badge,
        max_average_badge: query.max_average_badge,
        min_match_id: query.min_match_id,
        max_match_id: query.max_match_id,
        ..Default::default()
    };
    get_hero_stats(&state.batchers.player_hero_stats, query)
        .await
        .map(Json)
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn player_hero_stats_build_query_is_valid_sql(query: HeroStatsQuery) {
            assert_valid_sql(&build_query(&query));
        }
    }
}
