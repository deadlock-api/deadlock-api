use core::ops::AddAssign;
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use clickhouse::Row;
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};
use tracing::debug;
use utoipa::{IntoParams, ToSchema};

use super::common_filters::{
    DEFAULT_MIN_MATCHES, MatchScope, PlayerFilters, account_match_prefilter,
    default_min_matches_u32, filter_protected_accounts, join_filters, round_timestamps,
    with_legacy_id,
};
use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::parse::{comma_separated_deserialize_option, default_last_month_timestamp};
use crate::utils::sql::{cached_ch_query, having_clause, id_list, impl_match_info};

fn default_comb_size() -> Option<u8> {
    6.into()
}

/// Builds a `UInt128` bitmask (`OR` of `1 << hero_id`) for a hero id list, used to translate
/// `hasAll`/`hasAny` array membership checks into cheap bitwise ops. `bitOr` (not sum) so duplicate
/// ids can't carry into the wrong bit; empty list yields `0` (a no-op filter). Requires hero ids
/// `<= 127`, which the current roster (max 81) satisfies with headroom.
fn hero_id_mask(hero_ids: &[u32]) -> String {
    hero_ids
        .iter()
        .map(|h| format!("bitShiftLeft(toUInt128(1), {h})"))
        .reduce(|a, b| format!("bitOr({a}, {b})"))
        .unwrap_or_else(|| "toUInt128(0)".to_owned())
}

#[derive(Debug, Clone, Deserialize, IntoParams, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
pub(crate) struct HeroCombStatsQuery {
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
    /// Comma separated list of hero ids to include. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    include_hero_ids: Option<Vec<u32>>,
    /// Comma separated list of hero ids to exclude. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    exclude_hero_ids: Option<Vec<u32>>,
    /// Comma separated list of enemy hero ids to include. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    include_enemy_hero_ids: Option<Vec<u32>>,
    /// Comma separated list of enemy hero ids to exclude. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    exclude_enemy_hero_ids: Option<Vec<u32>>,
    /// The minimum number of matches played for a hero combination to be included in the response.
    #[serde(default = "default_min_matches_u32")]
    #[param(minimum = 1, default = 20)]
    min_matches: Option<u32>,
    /// The maximum number of matches played for a hero combination to be included in the response.
    #[serde(default)]
    #[param(minimum = 1)]
    max_matches: Option<u32>,
    /// The combination size to return.
    #[serde(default = "default_comb_size")]
    #[param(minimum = 2, maximum = 6, default = 6)]
    comb_size: Option<u8>,
    /// Filter for matches with a specific player account ID.
    #[serde(default, deserialize_with = "steam_id::de::account_id_option")]
    #[deprecated]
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

impl_match_info!(HeroCombStatsQuery);

#[derive(Debug, Clone, Row, Serialize, Deserialize, ToSchema)]
pub struct HeroCombStats {
    /// See more: <https://api.deadlock-api.com/v1/assets/heroes>
    pub hero_ids: Vec<u32>,
    pub wins: u64,
    pub losses: u64,
    pub matches: u64,
}

impl AddAssign<&Self> for HeroCombStats {
    fn add_assign(&mut self, rhs: &Self) {
        self.wins = self.wins.saturating_add(rhs.wins);
        self.losses = self.losses.saturating_add(rhs.losses);
        self.matches = self.matches.saturating_add(rhs.matches);
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one linear query builder reads clearer than split helpers"
)]
fn build_query(query: &HeroCombStatsQuery) -> String {
    let team_size = match query.game_mode.as_deref() {
        Some([GameMode::StreetBrawl]) => "4",
        Some(modes) if modes.contains(&GameMode::StreetBrawl) => {
            "if(any(game_mode) = 'StreetBrawl', 4, 6)"
        }
        _ => "6",
    };
    let player_filters = join_filters(
        &PlayerFilters {
            min_networth: query.min_networth,
            max_networth: query.max_networth,
            ..Default::default()
        }
        .build(),
    );
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    let account_filter_values = with_legacy_id(query.account_ids.as_deref(), query.account_id);
    let has_account_filter = !account_filter_values.is_empty();
    let account_list = id_list(&account_filter_values);
    let scope = MatchScope::new(
        query.match_mode.as_deref(),
        query.game_mode.as_deref(),
        query.match_info(),
    );
    // The account's matches from `player_match_stats` (sorted by account, within the request's
    // scope) rather than `match_player`'s account bloom filters, which are checked in every part
    // of the table: ~0.9 GB read for one account's combos before.
    let account_prefilter = account_match_prefilter(
        PlayerFilters {
            account_ids: Some(account_filter_values.as_slice()),
            ..Default::default()
        },
        &scope,
    )
    .map_or_default(|prefilter| format!(" AND {prefilter}"));

    let mut grouped_filters = vec![];
    if has_account_filter {
        grouped_filters.push(format!("hasAny(account_ids, [{account_list}])"));
    }
    if let Some(include_hero_ids) = &query.include_hero_ids {
        let mask = hero_id_mask(include_hero_ids);
        grouped_filters.push(format!("bitAnd(hero_mask, {mask}) = {mask}"));
    }
    if let Some(exclude_hero_ids) = &query.exclude_hero_ids {
        grouped_filters.push(format!(
            "bitAnd(hero_mask, {}) = 0",
            hero_id_mask(exclude_hero_ids)
        ));
    }
    if let Some(include_enemy_hero_ids) = &query.include_enemy_hero_ids {
        let mask = hero_id_mask(include_enemy_hero_ids);
        grouped_filters.push(format!("bitAnd(enemy_mask, {mask}) = {mask}"));
    }
    if let Some(exclude_enemy_hero_ids) = &query.exclude_enemy_hero_ids {
        grouped_filters.push(format!(
            "bitAnd(enemy_mask, {}) = 0",
            hero_id_mask(exclude_enemy_hero_ids)
        ));
    }
    let grouped_filters = join_filters(&grouped_filters);
    let mut having_filters = vec![];
    if let Some(min_matches) = query.min_matches {
        having_filters.push(format!(
            "({} < 6 OR matches >= {min_matches})",
            query.comb_size.unwrap_or(6)
        ));
    }
    if let Some(max_matches) = query.max_matches {
        having_filters.push(format!("matches <= {max_matches}"));
    }
    let having_clause = having_clause(&having_filters);
    let scope_filters = scope.sql();

    let required_hero_ids = [&query.include_hero_ids, &query.include_enemy_hero_ids]
        .into_iter()
        .flatten()
        .flatten()
        .copied()
        .sorted_unstable()
        .dedup()
        .collect_vec();
    // Matches that contain every required hero: one match id bitmap per hero, intersected. The
    // `count()` guard keeps the set empty when a required hero has no rows at all. Bitmaps over
    // a few heroes are far cheaper than a `GROUP BY match_id` over all of their rows (an
    // all-time 6-hero request held a 2.5 GB hash table).
    let hero_prefilter = if required_hero_ids.is_empty() {
        String::new()
    } else {
        let hero_list = id_list(&required_hero_ids);
        let hero_count = required_hero_ids.len();
        format!(
            " AND match_id IN (SELECT arrayJoin(if(count() = {hero_count}, \
             bitmapToArray(groupBitmapAndState(hero_matches)), [])) FROM (SELECT \
             groupBitmapState(match_id) AS hero_matches FROM match_player WHERE {scope_filters} \
             AND hero_id IN ({hero_list}) GROUP BY hero_id))"
        )
    };
    let (cte_account_select, array_join_account) = if has_account_filter {
        (
            ",\n        groupArrayIf(account_id, team = 'Team0') AS team0_account_ids,\n        \
             groupArrayIf(account_id, team = 'Team1') AS team1_account_ids",
            ",\n    [team0_account_ids, team1_account_ids] AS account_ids",
        )
    } else {
        ("", "")
    };
    // `optimize_use_projections = 0`: the per-match `GROUP BY match_id` and the `match_id IN`
    // probe stay cache-friendly on the base table (sorted by match_id); the hero-sorted
    // projection scatters them. On prod (2026-12-13) that cut CPU 30-54% on the heavy shapes.
    // Exception: a badge filter without a hero prefilter, where the projection's badge key
    // prunes ~4x the rows (base table +51% CPU there). Badge plus heroes was unchanged. An account
    // filter's match ids are a primary-key lookup on the base table, which the projection loses.
    let has_badge_filter = query.min_average_badge.is_some() || query.max_average_badge.is_some();
    let projections_setting =
        if has_badge_filter && required_hero_ids.is_empty() && !has_account_filter {
            ""
        } else {
            ", optimize_use_projections = 0"
        };
    format!(
        "
WITH hero_combinations AS (
    SELECT
        groupBitOrIf(bitShiftLeft(toUInt128(1), hero_id), team = 'Team0') AS team0_mask,
        groupBitOrIf(bitShiftLeft(toUInt128(1), hero_id), team = 'Team1') AS team1_mask,
        anyIf(won, team = 'Team0') AS team0_won,
        anyIf(won, team = 'Team1') AS team1_won{cte_account_select}
    FROM match_player
    WHERE {scope_filters}{account_prefilter}{hero_prefilter} {player_filters}
    GROUP BY match_id
    HAVING bitCount(team0_mask) = {team_size} AND bitCount(team1_mask) = {team_size}
)
SELECT
    arrayMap(i -> toUInt32(i), arrayFilter(i -> bitAnd(hero_mask, bitShiftLeft(toUInt128(1), i)) != 0, range(0, 128))) AS hero_ids,
    countIf(won) AS wins,
    countIf(not won) AS losses,
    wins + losses AS matches
FROM hero_combinations
ARRAY JOIN
    [team0_mask, team1_mask] AS hero_mask,
    [team1_mask, team0_mask] AS enemy_mask,
    [team0_won, team1_won] AS won{array_join_account}
WHERE true {grouped_filters}
GROUP BY hero_mask
{having_clause}
ORDER BY wins / greatest(1, matches) DESC
SETTINGS log_comment = 'hero_comb_stats', apply_patch_parts = 0, query_plan_execute_functions_after_sorting = 0, use_index_for_in_with_subqueries_max_values = 100000{projections_setting}
    "
    )
}

cached_ch_query! {
    fn run_query(3600) -> Vec<HeroCombStats>;
}

async fn get_comb_stats(
    ch_client: &clickhouse::Client,
    mut query: HeroCombStatsQuery,
) -> APIResult<Arc<Vec<HeroCombStats>>> {
    round_timestamps(&mut query.min_unix_timestamp, &mut query.max_unix_timestamp);
    let ch_query = build_query(&query);
    debug!(?ch_query);
    let comb_stats = run_query(ch_client, &ch_query).await?;
    let comb_size = match query.comb_size {
        Some(6) | None => return Ok(comb_stats),
        Some(x) => x,
    };
    let min_matches = query.min_matches.map_or(DEFAULT_MIN_MATCHES, u64::from);
    let max_matches = query
        .max_matches
        .map_or_else(|| u64::from(u32::MAX), u64::from);
    let mut comb_stats_agg: HashMap<Vec<u32>, HeroCombStats> = HashMap::new();
    for comb_stat in comb_stats.iter() {
        for comb_hero_ids in comb_stat
            .hero_ids
            .iter()
            .copied()
            .combinations(usize::from(comb_size))
        {
            comb_stats_agg
                .entry(comb_hero_ids)
                .or_insert_with_key(|hero_ids| HeroCombStats {
                    hero_ids: hero_ids.clone(),
                    wins: 0,
                    losses: 0,
                    matches: 0,
                })
                .add_assign(comb_stat);
        }
    }
    Ok(Arc::new(
        comb_stats_agg
            .into_values()
            .filter(|c| (min_matches..=max_matches).contains(&c.matches))
            .sorted_by(|a, b| {
                win_rate(b)
                    .total_cmp(&win_rate(a))
                    .then_with(|| a.hero_ids.cmp(&b.hero_ids))
            })
            .collect(),
    ))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "metric/ratio values are far below f64 precision limits"
)]
fn win_rate(stats: &HeroCombStats) -> f64 {
    stats.wins as f64 / stats.matches.max(1) as f64
}

fn validate_comb_size(comb_size: Option<u8>) -> APIResult<()> {
    if comb_size.is_some_and(|x| !(2..=6).contains(&x)) {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "Combination size must be between 2 and 6".to_owned(),
        ));
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/hero-comb-stats",
    params(HeroCombStatsQuery),
    responses(
        (status = OK, description = "Hero Comb Stats", body = [HeroCombStats]),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = INTERNAL_SERVER_ERROR, description = "Failed to fetch hero comb stats")
    ),
    tags = ["Analytics"],
    summary = "Hero Comb Stats",
    description = super::describe("
Retrieves overall statistics for each hero combination.

Results are cached for **1 hour**. The cache key is determined by the specific combination of filter parameters used in the query. Subsequent requests using the exact same filters within this timeframe will receive the cached response.

    ")
)]
pub(crate) async fn hero_comb_stats(
    Query(mut query): Query<HeroCombStatsQuery>,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    validate_comb_size(query.comb_size)?;
    #[expect(deprecated, reason = "reads the deprecated legacy query parameters")]
    filter_protected_accounts(&state, &mut query.account_ids, query.account_id).await?;
    get_comb_stats(&state.ch_client_ro, query).await.map(Json)
}

#[cfg(test)]
mod proptests {
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::{assert_valid_sql, dump_sql};

    #[test]
    fn sql_dump() {
        dump_sql("hero_comb_stats", build_query);
    }

    #[test]
    fn comb_size_validation() {
        validate_comb_size(None).unwrap();
        validate_comb_size(Some(2)).unwrap();
        validate_comb_size(Some(6)).unwrap();
        assert!(validate_comb_size(Some(1)).is_err());
        assert!(validate_comb_size(Some(7)).is_err());
    }

    #[test]
    fn win_rate_orders_fractions() {
        let stats = |wins, matches| HeroCombStats {
            hero_ids: vec![],
            wins,
            losses: matches - wins,
            matches,
        };
        assert!(win_rate(&stats(3, 4)) > win_rate(&stats(2, 4)));
        assert!(win_rate(&stats(0, 0)).abs() < f64::EPSILON);
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn hero_comb_stats_build_query_is_valid_sql(query: HeroCombStatsQuery) {
            assert_valid_sql(&build_query(&query));
        }
    }
}
