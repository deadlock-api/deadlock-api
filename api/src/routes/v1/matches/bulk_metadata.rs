use crate::services::ch_admission;
use crate::services::ch_cost::{TrackedLines, TrackedQuery as _};
use crate::services::clickhouse_budget;
use crate::services::client_slots::ClientSlot;
use crate::utils::sql::{
    DURATION_COLUMN, MatchInfoFilters, MatchPoolFilters, id_list, where_clause,
};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum_extra::extract::Query;
use cached::macros::cached;
use clickhouse_utils::cache::{TimeoutCooldown, query_key};
use clickhouse_utils::is_query_timeout;
use itertools::Itertools as _;
use serde::Deserialize;
use strum::Display;
use tracing::{debug, warn};
use utoipa::{IntoParams, ToSchema};

use crate::context::AppState;
use crate::error::{APIError, APIResult};
use crate::services::pending_matches::queue_unknown_matches;
use crate::services::protected_accounts::{sorted_protected_accounts, without_protected};
use crate::services::rate_limiter::describe;
use crate::services::rate_limiter::extractor::RateLimitKey;
use crate::utils::json_stream::{ResponseFormat, stream_rows};
use crate::utils::match_modes::{GameMode, MatchMode, reject_brawl_badge_filter};
use crate::utils::match_player_stats::{DUPLICATE_STATS, stats_array_expr, stored_stat};
use crate::utils::parse::{comma_separated_deserialize_option, default_true};
use crate::utils::types::SortDirectionAsc;

/// Timed-out queries fail fast for [`TimeoutCooldown::DEFAULT`] instead of running again. The
/// streamed rows bypass the query caches, so this route keeps its own cooldown. Replayed on 24 h
/// of production queries (2026-11-07): it answers 786 of 2,230 timeouts at once instead of after
/// 20 s and saves ~20k `ClickHouse` CPU-s a day; 357 of the 1,143 fail-fast answers would have
/// succeeded on the rerun. Like the caches' cooldowns, it is per API instance.
static TIMEOUT_COOLDOWN: LazyLock<TimeoutCooldown> = LazyLock::new(TimeoutCooldown::default);

/// Match-level column every request selects, appended after `players` as
/// `any(banned_hero_ids) as banned_hero_ids`.
const BANNED_HERO_IDS: &str = "banned_hero_ids";

const fn default_limit() -> u32 {
    1000
}

/// Wrap each dot-separated segment in backticks so reserved words like `on`
/// (legal column names in CH but parser-reserved tokens) are accepted as
/// identifiers. Input is assumed to have passed `is_valid_extra_column`, so
/// it cannot contain backticks.
fn quote_extra_column(col: &str) -> String {
    // The dropped duplicate `stats.gold_source_*` columns read the column they copied.
    let col = match col.split_once('.') {
        Some(("stats", subfield)) => format!("stats.{}", stored_stat(subfield)),
        _ => col.to_owned(),
    };
    col.split('.')
        .map(|seg| format!("`{seg}`"))
        .collect::<Vec<_>>()
        .join(".")
}

/// `account_id`, with 0 in place of the protected accounts: their players stay in the match, so
/// the teams and the match totals are complete.
fn anonymized_account_id(protected_accounts: &[u32]) -> String {
    format!(
        "if(match_player.account_id IN ({}), 0, match_player.account_id)",
        id_list(protected_accounts)
    )
}

fn is_valid_extra_column(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut at_segment_start = true;
    for c in s.chars() {
        if c == '.' {
            if at_segment_start {
                return false;
            }
            at_segment_start = true;
        } else if c == '_' || c.is_ascii_alphabetic() {
            at_segment_start = false;
        } else if c.is_ascii_digit() {
            if at_segment_start {
                return false;
            }
            at_segment_start = false;
        } else {
            return false;
        }
    }
    !at_segment_start
}

#[derive(Debug, Clone, Copy, Deserialize, ToSchema, Default, Display)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub(super) enum SortKey {
    #[default]
    MatchId,
    StartTime,
    AverageBadge,
}

#[derive(Debug, Clone, Deserialize, IntoParams, Default)]
#[cfg_attr(test, derive(proptest_derive::Arbitrary))]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is a public `include_*` query parameter"
)]
pub(super) struct BulkMatchMetadataQuery {
    // Parameters that influence what data is included in the response (SELECT)
    /// Include match info in the response. Its `average_badge_team0` and `average_badge_team1` are
    /// deprecated: Valve stopped sending them on 2026-07-30, so they are null for newer matches. Use
    /// `average_badge` instead.
    #[serde(default = "default_true")]
    #[param(inline, default = true)]
    include_info: bool,
    /// Include more match info in the response.
    #[serde(default)]
    include_more_info: bool,
    /// Include objectives in the response.
    #[serde(default)]
    include_objectives: bool,
    /// Include midboss in the response.
    #[serde(default)]
    include_mid_boss: bool,
    /// Include player info in the response.
    #[serde(default)]
    include_player_info: bool,
    /// Include only K/D/A fields (`kills`, `deaths`, `assists`) for players.
    #[serde(default)]
    include_player_kda: bool,
    /// Include player items in the response.
    #[serde(default)]
    include_player_items: bool,
    /// Include player stats in the response.
    #[serde(default)]
    include_player_stats: bool,
    /// Include only the final per-player stats (last sample of every `stats.*`
    /// time-series) as a single `final_stats` object. Far cheaper than
    /// `include_player_stats`, which returns the whole array per field.
    #[serde(default)]
    include_player_final_stats: bool,
    /// Include player death details in the response.
    #[serde(default)]
    include_player_death_details: bool,
    /// Include each player's damage matrix as `damage_matrix`, and the match's `slot_hero_ids`.
    /// `damage_matrix` is an array of end-of-match totals, one object per (`stat_type`, `source`,
    /// `dealer_slot`, `target_slot`): `stat_type` is `damage`, `healing`, `heal_prevented`,
    /// `regen`, `crowd_control` (milliseconds) or `mitigated_by_source`; `source` is the ability,
    /// item or weapon class name, a category (`Bullet`, `Ability`, `Melee`, `Misc`,
    /// `UnknownAbility`, not always the sum of the specific sources) or the crowd control /
    /// mitigation kind. `damage` entries also carry `mitigated` (damage the target's resistances
    /// prevented) and `lethal`. Slot 0 is every non-hero unit (troopers, neutrals, bosses,
    /// objectives); the hero of slot `s` is `slot_hero_ids[s]` (JSON arrays count from 0). For
    /// `mitigated_by_source` the dealer is the defender and the target the attacker. The
    /// per-sample series are only in `/v1/matches/{match_id}/metadata`. Adds ~130 entries per
    /// player, which count against the read budget.
    #[serde(default)]
    include_player_damage_matrix: bool,
    // Parameters that influence what data is included in the response (WHERE)
    /// Comma-separated game modes. Valid values: `normal`, `street_brawl`. Omit or pass empty string for no filter.
    #[serde(default, deserialize_with = "GameMode::deserialize_list")]
    #[param(value_type = Option<String>)]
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
    /// Comma separated list of match ids, limited by `limit`
    #[param(inline, min_items = 1, max_items = 1_000)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(
            strategy = "proptest::option::of(proptest::collection::vec(proptest::prelude::any::<u64>(), 0..=4))"
        )
    )]
    match_ids: Option<Vec<u64>>,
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
    /// Filter matches based on whether they are in the high skill range.
    is_high_skill_range_parties: Option<bool>,
    /// Filter matches based on whether they are in the low priority pool.
    is_low_pri_pool: Option<bool>,
    /// Filter matches based on whether they are in the new player pool.
    is_new_player_pool: Option<bool>,
    /// Filter matches by account IDs of players that participated in the match.
    #[serde(default)]
    #[serde(deserialize_with = "steam_id::de::account_ids_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    account_ids: Option<Vec<u32>>,
    /// Only include the players matching `account_ids` in the `players` array instead of all players of the match. Requires `account_ids`.
    #[serde(default)]
    only_filtered_players: bool,
    /// Filter matches based on the hero IDs. See more: <https://api.deadlock-api.com/v1/assets/heroes>
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    hero_ids: Option<Vec<u32>>,
    /// Hero ID to scope item filters to. Required when using `include_item_ids` or `exclude_item_ids`.
    item_filter_hero_id: Option<u32>,
    /// Comma separated list of item ids to include.
    /// Requires `item_filter_hero_id`. Returns matches where a player on the specified hero has ALL of these items.
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[param(value_type = Option<String>)]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    include_item_ids: Option<Vec<u32>>,
    /// Comma separated list of item ids to exclude.
    /// Requires `item_filter_hero_id`. Returns matches where a player on the specified hero has NONE of these items.
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[param(value_type = Option<String>)]
    #[cfg_attr(
        test,
        proptest(strategy = "crate::utils::proptest_utils::arb_small_u32_list()")
    )]
    exclude_item_ids: Option<Vec<u32>>,
    /// Comma separated list of extra match-level columns to include in the response.
    /// Each column is aggregated with `any(...)`. Only alphanumeric characters, underscores, and
    /// dots (for nested field access) are allowed.
    /// Example: `objectives_mask_team0,team_score`.
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(
            strategy = "proptest::option::of(proptest::collection::vec(\"[a-z][a-z0-9_]{0,6}(\\\\.[a-z][a-z0-9_]{0,6}){0,2}\", 0..=3))"
        )
    )]
    extra_match_columns: Option<Vec<String>>,
    /// Comma separated list of extra player-level columns to include in the response.
    /// Each column is added inside the player tuple. Only alphanumeric characters, underscores,
    /// and dots (for nested field access) are allowed.
    /// Example: `stats.player_damage,stats.player_healing`. Implicitly enables player fields.
    #[param(value_type = Option<String>)]
    #[serde(default, deserialize_with = "comma_separated_deserialize_option")]
    #[cfg_attr(
        test,
        proptest(
            strategy = "proptest::option::of(proptest::collection::vec(\"[a-z][a-z0-9_]{0,6}(\\\\.[a-z][a-z0-9_]{0,6}){0,2}\", 0..=3))"
        )
    )]
    extra_player_columns: Option<Vec<String>>,
    // Parameters that influence the ordering of the response (ORDER BY)
    /// The field to order the results by.
    #[serde(default)]
    #[param(inline)]
    order_by: SortKey,
    /// The direction to order the results by.
    #[serde(default)]
    #[param(inline)]
    order_direction: SortDirectionAsc,
    /// The maximum number of matches to return.
    #[serde(default = "default_limit")]
    #[param(minimum = 1, maximum = 10000, default = 1000)]
    limit: u32,
    /// The response format. Valid values: `json` (a JSON array), `ndjson` (newline-delimited JSON objects).
    #[serde(default)]
    #[param(inline)]
    #[cfg_attr(test, proptest(value = "ResponseFormat::Json"))]
    format: ResponseFormat,
}

/// `(select expression, output name)` for each column inside the per-match `players` array.
/// Empty when the request selects no player fields at all.
fn player_columns(query: &BulkMatchMetadataQuery) -> Vec<(String, String)> {
    let extra_player_columns = query
        .extra_player_columns
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|col| (quote_extra_column(col), col.replace('.', "_")))
        .collect_vec();
    let has_player_fields = query.include_player_info
        || query.include_player_kda
        || query.include_player_items
        || query.include_player_stats
        || query.include_player_final_stats
        || query.include_player_death_details
        || query.include_player_damage_matrix
        || !extra_player_columns.is_empty();
    if !has_player_fields {
        return vec![];
    }
    let mut names = vec![
        "account_id",
        "hero_id",
        "player_slot",
        "team",
        "hero_build_id",
        "pregame_hero_id",
    ];
    if query.include_player_info || query.include_player_kda {
        names.extend(["kills", "deaths", "assists"]);
    }
    if query.include_player_info {
        names.extend([
            "net_worth",
            "last_hits",
            "denies",
            "ability_points",
            "assigned_lane",
            "player_level",
            "abandon_match_time_s",
            "mvp_rank",
            "player_tracked_stats",
            "accolades",
            "hero_xp_rewards",
            "power_up_buffs",
            "hero_release_votes",
            "player_match_outcome",
            "player_rank_initial_display_rank",
            "player_rank_initial_flat_progress",
            "player_rank_final_flat_progress",
            "player_rank_desired_progress_change",
            "player_rank_initial_calibration_games",
            "player_rank_initial_demotion_protection_games",
            "player_rank_consumed_demotion_protection",
            "player_rank_initial_win_streak",
        ]);
    }
    if query.include_player_items {
        names.push("items");
    }
    if query.include_player_stats {
        names.push("stats");
    }
    if query.include_player_final_stats {
        names.push("final_stats");
    }
    if query.include_player_death_details {
        names.push("death_details");
    }
    if query.include_player_damage_matrix {
        names.push("damage_matrix");
    }
    // A tuple rejects repeated element names, so an extra column the flags already select
    // (or one listed twice) is dropped rather than failing the whole query.
    names
        .into_iter()
        .map(|name| {
            // Built per sub-field so the dropped duplicate `stats.gold_source_*` columns are
            // still served.
            let expr = if name == "stats" {
                stats_array_expr()
            } else {
                name.to_owned()
            };
            (expr, name.to_owned())
        })
        .chain(extra_player_columns)
        .unique_by(|(_, alias)| alias.clone())
        .collect()
}

fn players_select_field(columns: &[(String, String)], tuple_type: Option<&str>) -> String {
    let Some(tuple_type) = tuple_type else {
        let select_list = columns
            .iter()
            .map(|(expr, alias)| {
                if expr == alias {
                    expr.clone()
                } else {
                    format!("{expr} AS `{alias}`")
                }
            })
            .join(", ");
        return format!(
            "CAST(groupUniqArray(12)(formatRow('JSONEachRow', {select_list})), 'Array(JSON)') as players"
        );
    };
    let exprs = columns.iter().map(|(expr, _)| expr.as_str()).join(", ");
    let escaped_type = tuple_type.replace('\'', "\\'");
    format!("groupUniqArray(12)(CAST(tuple({exprs}), '{escaped_type}')) as players")
}

/// Removes `LowCardinality(...)` wrappers, which `CAST` rejects unless
/// `allow_suspicious_low_cardinality_types` is set.
fn strip_low_cardinality(ch_type: &str) -> String {
    const MARKER: &str = "LowCardinality(";
    let mut out = ch_type.to_owned();
    while let Some(start) = out.find(MARKER) {
        let open = start.saturating_add(MARKER.len());
        let mut depth = 1usize;
        let Some(close) = out.get(open..).and_then(|rest| {
            rest.char_indices().find_map(|(idx, c)| {
                match c {
                    '(' => depth = depth.saturating_add(1),
                    ')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                (depth == 0).then_some(open.saturating_add(idx))
            })
        }) else {
            break;
        };
        out.replace_range(close..=close, "");
        out.replace_range(start..open, "");
    }
    out
}

/// Column names of `match_player`, so unknown `extra_*_columns` entries are rejected with a
/// 400 instead of surfacing as a `ClickHouse` error. Nested columns are listed in their dotted
/// form (`items.item_id`), which is exactly what callers pass.
#[cached(
    ttl_secs = 3600,
    convert = "{ 0_u8 }",
    key = "u8",
    result_fallback = true
)]
async fn match_player_columns(
    ch_client: &clickhouse::Client,
) -> clickhouse::error::Result<HashSet<String>> {
    ch_client
        .query(
            "SELECT name FROM system.columns WHERE database = currentDatabase() AND table = 'match_player'",
        )
        .fetch_all_tracked::<String>()
        .await
        .map(|names| {
            let duplicates = DUPLICATE_STATS.iter().map(|(served, _)| format!("stats.{served}"));
            with_nested_parents(names.into_iter().chain(duplicates).collect())
        })
}

/// `system.columns` lists a `Nested` column only by its flattened subcolumns (`mid_boss.team_killed`),
/// but it can also be read whole by its parent name (`mid_boss`).
fn with_nested_parents(names: Vec<String>) -> HashSet<String> {
    names
        .into_iter()
        .flat_map(|name| {
            let parent = name.split_once('.').map(|(parent, _)| parent.to_owned());
            parent.into_iter().chain([name])
        })
        .collect()
}

/// Resolves the `ClickHouse` `Tuple(...)` type of one `players` element, so it can be built natively
/// instead of via a JSON text round trip. `None` when the lookup fails; only successes are cached.
#[cached(
    max_size = 1_000,
    ttl_secs = 3600,
    convert = r#"{ columns.iter().map(|(expr, _)| expr.as_str()).join(",") }"#,
    key = "String"
)]
async fn players_tuple_type(
    ch_client: &clickhouse::Client,
    columns: &[(String, String)],
) -> Option<String> {
    let type_exprs = columns
        .iter()
        .map(|(expr, _)| format!("toTypeName({expr})"))
        .join(", ");
    let rows: Vec<Vec<String>> = ch_client
        .query(&format!("SELECT [{type_exprs}] FROM match_player LIMIT 1"))
        .fetch_all_tracked()
        .await
        .inspect_err(|error| warn!(?error, "failed to resolve player column types"))
        .ok()?;
    let types = rows.into_iter().next()?;
    if types.len() != columns.len() {
        return None;
    }
    let fields = columns
        .iter()
        .zip(types)
        .map(|((_, alias), ch_type)| format!("{alias} {}", strip_low_cardinality(&ch_type)))
        .join(", ");
    Some(format!("Tuple({fields})"))
}

#[expect(
    clippy::too_many_lines,
    reason = "one linear query builder reads clearer than split helpers"
)]
fn build_query(
    query: BulkMatchMetadataQuery,
    players_tuple_type: Option<&str>,
    protected_accounts: &[u32],
) -> APIResult<String> {
    if (query.include_item_ids.is_some() || query.exclude_item_ids.is_some())
        && query.item_filter_hero_id.is_none()
    {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "item_filter_hero_id is required when using include_item_ids or exclude_item_ids",
        ));
    }
    if query.only_filtered_players && query.account_ids.as_ref().is_none_or(Vec::is_empty) {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "account_ids is required when using only_filtered_players",
        ));
    }

    for (param_name, cols) in [
        ("extra_match_columns", query.extra_match_columns.as_deref()),
        (
            "extra_player_columns",
            query.extra_player_columns.as_deref(),
        ),
    ] {
        let Some(cols) = cols else { continue };
        if cols.len() > 50 {
            return Err(APIError::status_msg(
                StatusCode::BAD_REQUEST,
                format!("{param_name} is limited to 50 entries"),
            ));
        }
        for col in cols {
            if !is_valid_extra_column(col) {
                return Err(APIError::status_msg(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Invalid {param_name} entry '{col}'. Only letters, digits, underscores, and dots (between identifier segments) are allowed."
                    ),
                ));
            }
        }
    }

    let mut select_fields: Vec<String> = vec![];
    if query.include_info {
        select_fields.extend(vec![
            "any(start_time) as start_time".to_owned(),
            "any(winning_team) as winning_team".to_owned(),
            "any(duration_s) as duration_s".to_owned(),
            "any(match_outcome) as match_outcome".to_owned(),
            "any(match_mode) as match_mode".to_owned(),
            "any(game_mode) as game_mode".to_owned(),
            "any(average_badge_team0) as average_badge_team0".to_owned(),
            "any(average_badge_team1) as average_badge_team1".to_owned(),
            "any(average_badge) as average_badge".to_owned(),
            "any(not_scored) as not_scored".to_owned(),
        ]);
    }
    if query.include_more_info {
        select_fields.extend(vec![
            "any(rewards_eligible) as rewards_eligible".to_owned(),
            "any(is_high_skill_range_parties) as is_high_skill_range_parties".to_owned(),
            "any(low_pri_pool) as low_pri_pool".to_owned(),
            "any(new_player_pool) as new_player_pool".to_owned(),
            "any(team_score) as team_score".to_owned(),
            "any(match_tracked_stats) as match_tracked_stats".to_owned(),
            "any(team0_tracked_stats) as team0_tracked_stats".to_owned(),
            "any(team1_tracked_stats) as team1_tracked_stats".to_owned(),
            "any(ranked_type) as ranked_type".to_owned(),
            "any(rank_interval) as rank_interval".to_owned(),
            "any(corrupted_penalty_seed) as corrupted_penalty_seed".to_owned(),
        ]);
    }
    if query.include_mid_boss {
        select_fields.push("any(mid_boss) as mid_boss".to_owned());
    }
    if query.include_objectives {
        select_fields.push("any(objectives) as objectives".to_owned());
    }
    // Resolves the slots of `damage_matrix` also when `only_filtered_players` drops players.
    if query.include_player_damage_matrix {
        select_fields.push("any(slot_hero_ids) as slot_hero_ids".to_owned());
    }
    if let Some(extra_match_columns) = &query.extra_match_columns {
        // `match_id` and `players` are always reserved; the rest are whatever the flags selected.
        let mut selected_names: HashSet<String> = select_fields
            .iter()
            .filter_map(|field| field.rsplit_once(" as ").map(|(_, alias)| alias.to_owned()))
            .chain(["match_id", "players", BANNED_HERO_IDS].map(str::to_owned))
            .collect();
        for col in extra_match_columns {
            let alias = col.replace('.', "_");
            if !selected_names.insert(alias.clone()) {
                continue;
            }
            let quoted = if col == "account_id" && !protected_accounts.is_empty() {
                anonymized_account_id(protected_accounts)
            } else {
                quote_extra_column(col)
            };
            select_fields.push(format!("any({quoted}) as `{alias}`"));
        }
    }
    // A player column named like a match-level alias (`any(created_at) as created_at`) would
    // bind to that aggregate inside `groupUniqArray` (ILLEGAL_AGGREGATION), so those are
    // qualified with the table. Only colliding columns are, keeping all other SQL unchanged.
    let match_aliases: HashSet<&str> = select_fields
        .iter()
        .filter_map(|field| {
            field
                .rsplit_once(" as ")
                .map(|(_, alias)| alias.trim_matches('`'))
        })
        .chain([BANNED_HERO_IDS])
        .collect();
    let player_columns = player_columns(&query)
        .into_iter()
        .map(|(expr, alias)| {
            if !protected_accounts.is_empty() {
                match alias.as_str() {
                    "account_id" => return (anonymized_account_id(protected_accounts), alias),
                    // Players often play a build they published, which names its author.
                    "hero_build_id" => {
                        let expr = format!(
                            "if(match_player.account_id IN ({}), NULL, match_player.hero_build_id)",
                            id_list(protected_accounts)
                        );
                        return (expr, alias);
                    }
                    _ => {}
                }
            }
            let root = expr.split('.').next().unwrap_or_default().trim_matches('`');
            if match_aliases.contains(root) {
                (format!("match_player.{expr}"), alias)
            } else {
                (expr, alias)
            }
        })
        .collect_vec();
    let has_player_fields = !player_columns.is_empty();
    if has_player_fields {
        select_fields.push(players_select_field(&player_columns, players_tuple_type));
    }

    if select_fields.is_empty() {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "No fields selected",
        ));
    }

    // Only meaningful for the named-tuple path, and it restores exactly the null-dropping
    // that `Array(JSON)` did before.
    let settings = if players_tuple_type.is_some() {
        " SETTINGS log_comment = 'bulk_metadata', output_format_json_skip_null_value_in_named_tuples = 1 "
    } else {
        " SETTINGS log_comment = 'bulk_metadata' "
    };
    let has_explicit_match_ids = query.match_ids.as_ref().is_some_and(|ids| !ids.is_empty());
    // A lower bound on time or match_id lets match_player prune partitions; without one it
    // is a costlier read than the narrow player_match_history.
    let has_lower_bound = has_explicit_match_ids
        || query.min_unix_timestamp.is_some()
        || query.min_match_id.is_some_and(|id| id > 0);

    // Pool flags exist only on match_player, not on player_match_stats.
    let pool_filters = MatchPoolFilters {
        is_high_skill_range_parties: query.is_high_skill_range_parties,
        is_low_pri_pool: query.is_low_pri_pool,
        is_new_player_pool: query.is_new_player_pool,
    };
    let wide_only_filter = !pool_filters.is_empty();
    let match_info_filters = MatchInfoFilters {
        min_unix_timestamp: query.min_unix_timestamp,
        max_unix_timestamp: query.max_unix_timestamp,
        min_match_id: query.min_match_id.filter(|&id| id > 0),
        max_match_id: query.max_match_id,
        min_average_badge: query.min_average_badge,
        max_average_badge: query.max_average_badge,
        min_duration_s: query.min_duration_s.filter(|&d| d > 0),
        max_duration_s: query.max_duration_s,
    };
    // Match-level filters with every column qualified by `prefix`.
    let match_filters = |prefix: &str| {
        let mut filters = vec![
            MatchMode::sql_filter_with_prefix(query.match_mode.as_deref(), prefix),
            GameMode::sql_filter_with_prefix(query.game_mode.as_deref(), prefix),
        ];
        filters.extend(match_info_filters.predicates(prefix, DURATION_COLUMN));
        if let Some(match_ids) = query.match_ids.as_deref()
            && !match_ids.is_empty()
        {
            filters.push(format!("{prefix}match_id IN ({})", id_list(match_ids)));
        }
        filters.extend(pool_filters.predicates_with_prefix(prefix));
        filters
    };
    let info_filters = match_filters("");
    // The flat path selects aggregates aliased like the columns (`any(average_badge) AS
    // average_badge`); unqualified names in its WHERE would bind to those aliases.
    let qualified_info_filters = match_filters("match_player.");

    // Player filters - conditions that require subqueries on match_player
    let mut player_filters = vec![];
    let mut account_filter = None;
    let mut players_filter = None;
    if let Some(account_ids) = query.account_ids
        && !account_ids.is_empty()
    {
        let filter = format!("account_id IN ({})", id_list(&account_ids));
        if query.only_filtered_players {
            players_filter = Some(format!("match_player.{filter}"));
        }
        player_filters.push(filter.clone());
        account_filter = Some(filter);
    }
    if let Some(hero_ids) = query.hero_ids
        && !hero_ids.is_empty()
    {
        player_filters.push(format!("hero_id IN ({})", id_list(&hero_ids)));
    }

    if let Some(item_filter_hero_id) = query.item_filter_hero_id {
        player_filters.push(format!("hero_id = {item_filter_hero_id}"));
    }
    let include_item_ids = query
        .include_item_ids
        .as_deref()
        .filter(|ids| !ids.is_empty());
    let exclude_item_ids = query
        .exclude_item_ids
        .as_deref()
        .filter(|ids| !ids.is_empty());
    let advanced_player_filters = include_item_ids.is_some() || exclude_item_ids.is_some();
    if let Some(include_item_ids) = include_item_ids {
        player_filters.push(format!(
            "hasAll(items.item_id, [{}])",
            id_list(include_item_ids)
        ));
    }
    if let Some(exclude_item_ids) = exclude_item_ids {
        player_filters.push(format!(
            "NOT hasAny(items.item_id, [{}])",
            id_list(exclude_item_ids)
        ));
    }

    // The flat path applies the player filters as `match_id IN (...)`. The CTE path joins
    // them instead: an IN-subquery inside t_matches leaves that plan uncloneable, and
    // ClickHouse 26.9 then fails to build the primary-key set for the outer
    // `match_id IN t_matches` (NOT_IMPLEMENTED "Cannot clone a plan holding a
    // DelayedCreatingSets step with sets").
    // Set when the player filters run on match_player itself: the CTE path then applies them in
    // the same pass as the match filters (see `t_matches_source`).
    let mut single_pass_filters: Option<Vec<String>> = None;
    let player_filter_subquery = if player_filters.is_empty() {
        None
    } else if advanced_player_filters || (account_filter.is_none() && has_lower_bound) {
        // Without an account player_match_history has no key to prune on and is read whole
        // (~494M rows for a hero filter); bounded match_player reads ~6M (measured
        // -69% CPU). Matches whose match_player rows lack the hero's player are no longer
        // returned, matching the `players` array.
        let mut match_player_filters = info_filters.clone();
        match_player_filters.extend(player_filters);
        let subquery = format!(
            "SELECT match_id FROM match_player WHERE {}",
            match_player_filters.join(" AND ")
        );
        single_pass_filters = Some(match_player_filters);
        Some(subquery)
    } else {
        Some(format!(
            "SELECT match_id FROM player_match_history WHERE {}",
            player_filters.join(" AND ")
        ))
    };
    let player_filter_in = player_filter_subquery
        .as_ref()
        .map(|sub| format!("match_id IN ({sub})"));

    // Inner CTE groups by match_id — non-key columns must be aggregated.
    let inner_order_expr = match query.order_by {
        SortKey::MatchId => "match_id",
        SortKey::StartTime => "any(start_time)",
        SortKey::AverageBadge => "coalesce(any(average_badge), 0)",
    };
    let order = format!(" ORDER BY {} {} ", inner_order_expr, query.order_direction);
    // Outer query has GROUP BY match_id, so non-group columns must be aggregated.
    // Columns are table-qualified to bypass ClickHouse alias substitution: when
    // include_info=true the SELECT exposes aliases like `start_time` whose name
    // collides with the underlying column, and an unqualified `any(start_time)`
    // in ORDER BY would be re-expanded into `any(any(start_time))`.
    let outer_order = match query.order_by {
        SortKey::MatchId => format!(" ORDER BY match_id {} ", query.order_direction),
        SortKey::StartTime => {
            format!(
                " ORDER BY any(match_player.start_time) {} ",
                query.order_direction
            )
        }
        SortKey::AverageBadge => format!(
            " ORDER BY coalesce(any(match_player.average_badge), 0) {} ",
            query.order_direction
        ),
    };
    let limit = format!(" LIMIT {} ", query.limit);

    select_fields.push(format!("any({BANNED_HERO_IDS}) as {BANNED_HERO_IDS}"));

    let select = format!(
        "SELECT match_player.match_id as match_id, {}",
        select_fields.join(", ")
    );
    let query = if has_explicit_match_ids {
        // Flat single-scan path: when match_ids are explicit, skip the CTE.
        // The literal IN list lets ClickHouse apply primary-key granule pruning
        // (−85% parts, −63% read_rows, −15% peak memory vs the CTE path).
        // Explicit ids touch a few rows in many parts, and each part read by a thread builds a
        // reader that resolves every `stats.*` subcolumn against the whole Nested type. Four
        // threads build fewer readers: 12 ids CPU -40%, memory -43%; 500+ ids CPU -19%; wall
        // n.s.
        let tail = format!(
            " GROUP BY match_player.match_id {outer_order}{limit}{}, max_threads = 4 ",
            settings.trim_end()
        );
        let qualified: Vec<String> = qualified_info_filters
            .into_iter()
            .chain(player_filter_in.map(|f| format!("match_player.{f}")))
            .chain(players_filter)
            .collect();
        let outer_where = where_clause(&qualified);
        format!("{select} FROM match_player{outer_where}{tail}")
    } else {
        // CTE path: materialize qualifying match_ids first, then aggregate.
        // Required when there are no explicit match_ids because ORDER+LIMIT must
        // be applied before the expensive per-player aggregation.
        // An account-scoped selection is a primary-key range on player_match_stats, where
        // match_player opens one granule per match of the account through the bloom-filter
        // index (measured -15% wall, -59% read_rows). The player-filter subquery stays as the
        // join in join_clause, so the match set is unchanged. Item filters and pool flags need
        // columns only match_player has.
        // Player filters on match_player need no join: every row carries its match's columns, so
        // a match qualifies exactly when one of its rows passes the match and player filters
        // together. The join re-read the match columns of the whole window to find the matches
        // its right side had already found (hero + item, 7 days: 1.74 GB -> 257 MB; 38 days:
        // 9.4 -> 1.9 GB; same match ids), and in `match_id` order the single pass stops at the
        // `LIMIT`.
        let join_clause = player_filter_subquery
            .as_ref()
            .filter(|_| single_pass_filters.is_none())
            .map_or_default(|sub| {
                format!(
                    " INNER JOIN (SELECT DISTINCT match_id AS _pf_match_id FROM ({sub})) pf \
                     ON match_id = pf._pf_match_id"
                )
            });
        let t_matches_source = match &account_filter {
            Some(account_filter) if !advanced_player_filters && !wide_only_filter => {
                let mut conds = vec![account_filter.clone()];
                conds.extend(info_filters.iter().cloned());
                format!(
                    "player_match_stats{join_clause} WHERE {}",
                    conds.join(" AND ")
                )
            }
            _ => {
                let conds = single_pass_filters.as_ref().unwrap_or(&info_filters);
                let source = if conds.is_empty() {
                    format!("match_player{join_clause}")
                } else {
                    format!("match_player{join_clause} WHERE {}", conds.join(" AND "))
                };
                match query.order_by {
                    // With a player filter the probe would repeat the join, computing its
                    // right side (all of player_match_history for a hero) a second time.
                    SortKey::StartTime if player_filter_subquery.is_none() => {
                        let bound = start_time_bound(&source, query.order_direction, query.limit);
                        let joiner = if conds.is_empty() { " WHERE " } else { " AND " };
                        format!("{source}{joiner}{bound}")
                    }
                    SortKey::StartTime | SortKey::MatchId | SortKey::AverageBadge => source,
                }
            }
        };
        // In `match_id` order `DISTINCT` reads match_player in key order and stops at the
        // `LIMIT`; `GROUP BY` aggregates every matching row first (an unbounded
        // `max_match_id` page: 408M rows, 5 CPU-s -> 2.8M rows, 0.6 CPU-s).
        let t_matches = match query.order_by {
            SortKey::MatchId => {
                format!("SELECT DISTINCT match_id FROM {t_matches_source}{order}{limit}")
            }
            SortKey::StartTime | SortKey::AverageBadge => {
                format!("SELECT match_id FROM {t_matches_source} GROUP BY match_id {order} {limit}")
            }
        };
        let players_filter = players_filter.map_or_default(|f| format!(" AND {f} "));
        let tail = format!(" GROUP BY match_player.match_id {outer_order}{limit}{settings}");
        format!(
            "WITH t_matches AS ({t_matches})\
             {select} FROM match_player WHERE match_player.match_id IN t_matches {players_filter}{tail}"
        )
    };
    debug!(?query);
    Ok(query)
}

/// A filter on `start_time` that lets a `start_time`-ordered page of `source` prune
/// `match_player` without changing the page.
///
/// Take the `limit` matches of `source` with the highest match ids (`desc`) and the earliest
/// `start_time` among them (`asc`: lowest ids, latest `start_time`). Those `limit` matches all
/// pass the filter, so every match of the page does too, however loosely `start_time` follows
/// the match id. In practice it follows closely (above match id 60M a match starts at most
/// 29 s before one with a lower id), so the filter keeps little more than the page. The probe
/// reads `match_player` in key order and stops at the limit, like the `match_id` order.
/// The server evaluates the scalar subquery before index analysis, so the `start_time` minmax
/// indexes prune by its value. Without the filter an unbounded page grouped every match first,
/// which timed out in prod: on a local 549M-row copy 11.6 CPU-s and 11 GiB, with it
/// 0.1–0.3 CPU-s and ~60 MiB.
fn start_time_bound(source: &str, direction: SortDirectionAsc, limit: u32) -> String {
    let (op, agg) = match direction {
        SortDirectionAsc::Desc => (">=", "min"),
        SortDirectionAsc::Asc => ("<=", "max"),
    };
    format!(
        "start_time {op} (SELECT {agg}(start_time) FROM match_player WHERE match_id IN \
         (SELECT DISTINCT match_id FROM {source} ORDER BY match_id {direction} LIMIT {limit}))"
    )
}

fn fetch_lines(
    ch_client: &clickhouse::Client,
    query: &str,
) -> clickhouse::error::Result<TrackedLines> {
    ch_client.query(query).fetch_lines_tracked("JSONEachRow")
}

/// `e`, the error reading the first row, as an API error, starting the cooldown of the query with
/// key `key` if it timed out. The grouped and sorted rows arrive only once the query is done, so
/// its timeouts land here and not in the middle of a streamed response.
async fn cool_down_timeout(key: u128, e: std::io::Error) -> APIError {
    let timed_out = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<clickhouse::error::Error>())
        .is_some_and(is_query_timeout);
    if !timed_out {
        return e.into();
    }
    let error = Arc::new(clickhouse::error::Error::from(e));
    let retry_after = TIMEOUT_COOLDOWN.start(key, Arc::clone(&error)).await;
    APIError::ClickhouseTimedOut { error, retry_after }
}

#[utoipa::path(
    get,
    path = "/metadata",
    params(BulkMatchMetadataQuery),
    responses(
        (status = OK, content(
            (Vec<Object> = "application/json"),
            // With `format=ndjson`: one match object per line.
            (String = "application/x-ndjson"),
        )),
        (status = BAD_REQUEST, description = "Provided parameters are invalid."),
        (status = TOO_MANY_REQUESTS, description = "Rate limit exceeded"),
    ),
    tags = ["Matches"],
    summary = "Bulk Metadata",
    description = describe(
        "
This endpoints lets you fetch multiple match metadata at once. The response is a JSON array of match metadata.

When player info is included, each player object contains `hero_build_id` and `pregame_hero_id` fields (if available) from demo analysis.

> **Note:** The `hero_build_id` represents the first build the player had selected when the game started. It does not reflect any build changes made during the match.

> **Note:** The `pregame_hero_id` is the hero the player had locked before the pre-game swap window (`null` if unknown). A player swapped heroes when it differs from their `hero_id`.

> **Note:** Players who opted out of tracking have an `account_id` of 0 and no `hero_build_id`. A match can have several of them: tell them apart by `player_slot`.

    ",
        clickhouse_budget::limits(),
    )
)]
pub(super) async fn bulk_metadata(
    Query(mut query): Query<BulkMatchMetadataQuery>,
    rate_limit_key: RateLimitKey,
    State(state): State<AppState>,
) -> APIResult<impl IntoResponse> {
    let slot = clickhouse_budget::acquire_slot(&rate_limit_key)?;
    reject_brawl_badge_filter(
        query.game_mode.as_deref(),
        query.min_average_badge,
        query.max_average_badge,
    )?;
    if let Some(account_ids) = query.account_ids {
        let filtered_account_ids = without_protected(&state, account_ids).await?;
        if filtered_account_ids.is_empty() {
            return Err(APIError::protected_user());
        }
        query.account_ids = Some(filtered_account_ids);
    }
    clickhouse_budget::admit(&state, &rate_limit_key).await?;
    let charge = clickhouse_budget::Charge::new(
        &state,
        &rate_limit_key,
        clickhouse_budget::Endpoint::BulkMetadata,
    );
    let response = fetch_metadata(&state, query, slot).await;
    // On every outcome, so the column lookups of a rejected request are charged too.
    charge.record().await;
    response
}

/// Validates `query` against the stored columns and runs it, holding `slot` until the response is
/// built.
async fn fetch_metadata(
    state: &AppState,
    query: BulkMatchMetadataQuery,
    slot: ClientSlot,
) -> APIResult<impl IntoResponse + use<>> {
    if query.limit == 0 || query.limit > 10000 {
        return Err(APIError::status_msg(
            StatusCode::BAD_REQUEST,
            "limit must be between 1 and 10000".to_owned(),
        ));
    }
    if query.extra_match_columns.is_some() || query.extra_player_columns.is_some() {
        let known_columns = match_player_columns(&state.ch_client_ro).await?;
        for (param_name, cols) in [
            ("extra_match_columns", &query.extra_match_columns),
            ("extra_player_columns", &query.extra_player_columns),
        ] {
            // Malformed entries are left to build_query, which reports the syntax problem.
            if let Some(col) = cols
                .iter()
                .flatten()
                .find(|col| is_valid_extra_column(col) && !known_columns.contains(col.as_str()))
            {
                return Err(APIError::status_msg(
                    StatusCode::BAD_REQUEST,
                    format!("Unknown {param_name} entry '{col}': match_player has no such column"),
                ));
            }
        }
    }
    debug!(?query);
    if let Some(match_ids) = query.match_ids.clone().filter(|ids| !ids.is_empty()) {
        // Queue requested matches we have no metadata for, off the request path.
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = queue_unknown_matches(&state, &match_ids).await {
                warn!("Failed to queue unknown matches: {e}");
            }
        });
    }
    let format = query.format;
    let player_columns = player_columns(&query);
    let players_tuple_type = if player_columns.is_empty() {
        None
    } else {
        players_tuple_type(&state.ch_client_ro, &player_columns).await
    };
    let protected_accounts = sorted_protected_accounts(&state.pg_client).await?;
    let query = build_query(query, players_tuple_type.as_deref(), &protected_accounts)?;
    let key = query_key(&query);
    if let Some((error, retry_after)) = TIMEOUT_COOLDOWN.check(key).await {
        return Err(APIError::ClickhouseTimedOut { error, retry_after });
    }
    let permit = ch_admission::acquire()
        .await
        .map_err(APIError::ClickhouseBusy)?;
    let lines = fetch_lines(&state.ch_client_ro, &query).inspect_err(|e| permit.observe(e))?;
    let rows = match stream_rows(lines, format, (permit, slot)).await {
        Ok(rows) => rows,
        Err(e) => return Err(cool_down_timeout(key, e).await),
    };
    let Some(body) = rows else {
        return Err(APIError::status_msg(
            StatusCode::NOT_FOUND,
            "No matches found".to_owned(),
        ));
    };
    Ok(([(header::CONTENT_TYPE, format.content_type())], body))
}

#[cfg(test)]
mod proptests {
    use core::assert_matches;
    use proptest::prelude::*;

    use super::*;
    use crate::utils::proptest_utils::assert_valid_sql;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 32, max_shrink_iters: 16, failure_persistence: None, .. ProptestConfig::default() })]

        #[test]
        fn bulk_metadata_build_query_is_valid_sql(query: BulkMatchMetadataQuery) {
            // build_query returns Err for invalid param combos (e.g. item filter
            // without hero id); those aren't SQL bugs — only validate the Ok path.
            if let Ok(sql) = build_query(query, None, &[]) {
                assert_valid_sql(&sql);
            }
        }
    }

    #[tokio::test]
    async fn timeouts_start_a_cooldown_and_other_errors_do_not() {
        let timeout = std::io::Error::from(clickhouse::error::Error::BadResponse(
            "Code: 159. Timeout exceeded (TIMEOUT_EXCEEDED)".to_owned(),
        ));
        let error = cool_down_timeout(query_key("SELECT 'timeout'"), timeout).await;
        assert_matches!(error, APIError::ClickhouseTimedOut { .. });
        let cooling = TIMEOUT_COOLDOWN.check(query_key("SELECT 'timeout'")).await;
        assert!(cooling.is_some_and(|(error, _)| is_query_timeout(&error)));

        let other = std::io::Error::from(clickhouse::error::Error::BadResponse(
            "Code: 60. UNKNOWN_TABLE".to_owned(),
        ));
        let error = cool_down_timeout(query_key("SELECT 'other'"), other).await;
        assert_matches!(error, APIError::Io(_));
        assert!(
            TIMEOUT_COOLDOWN
                .check(query_key("SELECT 'other'"))
                .await
                .is_none()
        );
    }

    #[test]
    fn account_scoped_match_selection_reads_player_match_stats() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_info: true,
                account_ids: Some(vec![848124002]),
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert_valid_sql(&sql);
        assert!(
            sql.contains(
                "t_matches AS (SELECT DISTINCT match_id FROM player_match_stats INNER JOIN"
            )
        );
        assert!(sql.contains(
            "WHERE account_id IN (848124002) AND match_mode IN ('Ranked', 'Unranked') AND"
        ));
        assert!(
            sql.contains(
                "SELECT match_id FROM player_match_history WHERE account_id IN (848124002)"
            )
        );
    }

    #[test]
    fn pool_flags_keep_the_match_selection_on_match_player() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_info: true,
                account_ids: Some(vec![848124002]),
                is_low_pri_pool: Some(false),
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert!(
            sql.contains("t_matches AS (SELECT DISTINCT match_id FROM match_player INNER JOIN")
        );
        assert!(!sql.contains("FROM player_match_stats"));
    }

    fn start_time_ordered(query: BulkMatchMetadataQuery) -> String {
        build_query(
            BulkMatchMetadataQuery {
                include_info: true,
                order_by: SortKey::StartTime,
                ..query
            },
            None,
            &[],
        )
        .expect("query should build")
    }

    #[test]
    fn start_time_order_bounds_start_time_by_the_newest_match_ids() {
        let sql = start_time_ordered(BulkMatchMetadataQuery {
            game_mode: Some(vec![GameMode::Normal]),
            order_direction: SortDirectionAsc::Desc,
            limit: 1000,
            ..BulkMatchMetadataQuery::default()
        });
        assert_valid_sql(&sql);
        assert!(sql.contains(
            "t_matches AS (SELECT match_id FROM match_player WHERE match_mode IN ('Ranked', 'Unranked') AND game_mode = 1 \
             AND start_time >= (SELECT min(start_time) FROM match_player WHERE match_id IN \
             (SELECT DISTINCT match_id FROM match_player WHERE match_mode IN ('Ranked', 'Unranked') AND game_mode = 1 \
             ORDER BY match_id desc LIMIT 1000)) GROUP BY match_id  ORDER BY any(start_time) desc   LIMIT 1000 )"
        ));
    }

    #[test]
    fn ascending_start_time_order_bounds_from_above() {
        let sql = start_time_ordered(BulkMatchMetadataQuery {
            limit: 10,
            ..BulkMatchMetadataQuery::default()
        });
        assert_valid_sql(&sql);
        assert!(sql.contains(
            "start_time <= (SELECT max(start_time) FROM match_player WHERE match_id IN \
             (SELECT DISTINCT match_id FROM match_player WHERE"
        ));
        assert!(sql.contains("ORDER BY match_id asc LIMIT 10))"));
    }

    #[test]
    fn player_filtered_start_time_order_has_no_bound() {
        for (query, joined) in [
            (
                BulkMatchMetadataQuery {
                    hero_ids: Some(vec![13]),
                    limit: 50,
                    ..BulkMatchMetadataQuery::default()
                },
                true,
            ),
            (
                BulkMatchMetadataQuery {
                    item_filter_hero_id: Some(13),
                    include_item_ids: Some(vec![1_282_141_666]),
                    limit: 50,
                    ..BulkMatchMetadataQuery::default()
                },
                false,
            ),
        ] {
            let sql = start_time_ordered(query);
            assert_valid_sql(&sql);
            assert_eq!(
                sql.contains(" pf ON match_id = pf._pf_match_id"),
                joined,
                "{sql}"
            );
            assert!(!sql.contains("max(start_time)"), "{sql}");
        }
    }

    #[test]
    fn match_player_player_filters_select_matches_in_one_pass() {
        for (query, single_pass) in [
            // Item filter.
            (
                BulkMatchMetadataQuery {
                    include_info: true,
                    hero_ids: Some(vec![13]),
                    item_filter_hero_id: Some(13),
                    include_item_ids: Some(vec![630_839_635]),
                    min_unix_timestamp: Some(1_792_033_920),
                    min_average_badge: Some(91),
                    include_player_items: true,
                    limit: 60,
                    ..BulkMatchMetadataQuery::default()
                },
                true,
            ),
            // Hero filter with a lower bound runs on match_player too.
            (
                BulkMatchMetadataQuery {
                    include_info: true,
                    hero_ids: Some(vec![13]),
                    min_match_id: Some(130_000_000),
                    limit: 60,
                    ..BulkMatchMetadataQuery::default()
                },
                true,
            ),
            // Unbounded hero filter reads player_match_history: still joined.
            (
                BulkMatchMetadataQuery {
                    include_info: true,
                    hero_ids: Some(vec![13]),
                    limit: 60,
                    ..BulkMatchMetadataQuery::default()
                },
                false,
            ),
        ] {
            let sql = build_query(query, None, &[]).expect("query should build");
            assert_valid_sql(&sql);
            assert_eq!(!sql.contains("_pf_match_id"), single_pass, "{sql}");
            if single_pass {
                assert!(
                    sql.starts_with(
                        "WITH t_matches AS (SELECT DISTINCT match_id FROM match_player WHERE "
                    ),
                    "{sql}"
                );
                assert!(sql.contains("hero_id IN (13)"), "{sql}");
            }
        }
    }

    #[test]
    fn start_time_bound_only_applies_to_match_player_start_time_order() {
        let account_scoped = start_time_ordered(BulkMatchMetadataQuery {
            account_ids: Some(vec![848124002]),
            limit: 50,
            ..BulkMatchMetadataQuery::default()
        });
        assert!(account_scoped.contains("FROM player_match_stats"));
        assert!(!account_scoped.contains("SELECT min(start_time)"));
        assert!(!account_scoped.contains("SELECT max(start_time)"));
        for order_by in [SortKey::MatchId, SortKey::AverageBadge] {
            let sql = build_query(
                BulkMatchMetadataQuery {
                    include_info: true,
                    order_by,
                    limit: 50,
                    ..BulkMatchMetadataQuery::default()
                },
                None,
                &[],
            )
            .expect("query should build");
            assert!(!sql.contains("min(start_time)"), "{order_by:?}: {sql}");
            assert!(!sql.contains("max(start_time)"), "{order_by:?}: {sql}");
        }
    }

    #[test]
    fn extra_player_columns_already_selected_are_dropped() {
        let query = BulkMatchMetadataQuery {
            include_player_info: true,
            extra_player_columns: Some(vec![
                "hero_id".to_owned(),
                "player_rank_initial_display_rank".to_owned(),
                "stats.player_damage".to_owned(),
                "stats.player_damage".to_owned(),
            ]),
            limit: 50,
            ..BulkMatchMetadataQuery::default()
        };
        let aliases = player_columns(&query)
            .into_iter()
            .map(|(_, alias)| alias)
            .collect_vec();
        assert_eq!(aliases.iter().unique().count(), aliases.len());
        assert_eq!(
            aliases.last().map(String::as_str),
            Some("stats_player_damage")
        );

        let sql = build_query(query, None, &[]).expect("query should build");
        assert_valid_sql(&sql);
        assert_eq!(sql.matches("player_rank_initial_display_rank").count(), 1);
        assert_eq!(sql.matches("`stats`.`player_damage`").count(), 1);
    }

    #[test]
    fn dropped_duplicate_stats_read_their_original() {
        let query = BulkMatchMetadataQuery {
            include_player_stats: true,
            extra_player_columns: Some(vec!["stats.gold_source_lane_creeps_damage".to_owned()]),
            limit: 50,
            ..BulkMatchMetadataQuery::default()
        };
        let columns = player_columns(&query);
        let stats = columns.iter().find(|(_, alias)| alias == "stats");
        assert_eq!(
            stats.map(|(expr, _)| expr.clone()),
            Some(stats_array_expr())
        );
        let extra = columns
            .iter()
            .find(|(_, alias)| alias == "stats_gold_source_lane_creeps_damage");
        assert_eq!(
            extra.map(|(expr, _)| expr.as_str()),
            Some("`stats`.`creep_damage`")
        );

        let sql = build_query(query, None, &[]).expect("query should build");
        assert_valid_sql(&sql);
        assert!(!sql.contains("stats.gold_source_lane_creeps_damage"));
    }

    #[test]
    fn extra_match_columns_already_selected_are_dropped() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_info: true,
                extra_match_columns: Some(vec![
                    "match_id".to_owned(),
                    "average_badge".to_owned(),
                    "team_score".to_owned(),
                    "team_score".to_owned(),
                    "banned_hero_ids".to_owned(),
                ]),
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert_valid_sql(&sql);
        assert!(!sql.contains("any(`match_id`)"));
        assert!(!sql.contains("any(`average_badge`)"));
        assert!(!sql.contains("any(`banned_hero_ids`)"));
        assert_eq!(sql.matches("any(`team_score`) as `team_score`").count(), 1);
    }

    #[test]
    fn player_columns_named_like_match_aliases_are_qualified() {
        // All three shapes failed in prod with ILLEGAL_AGGREGATION: the player column bound to the
        // match-level `any(...)` alias of the same name.
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_more_info: true,
                include_player_info: true,
                extra_match_columns: Some(vec!["created_at".to_owned()]),
                extra_player_columns: Some(vec![
                    "ranked_type".to_owned(),
                    "created_at".to_owned(),
                    "won".to_owned(),
                    "banned_hero_ids".to_owned(),
                ]),
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert_valid_sql(&sql);
        assert!(sql.contains("match_player.`ranked_type` AS `ranked_type`"));
        assert!(sql.contains("match_player.`created_at` AS `created_at`"));
        assert!(sql.contains("match_player.`banned_hero_ids` AS `banned_hero_ids`"));
        assert!(sql.contains(", `won` AS `won`") || sql.contains(", `won`"));
        assert!(!sql.contains("match_player.`won`"));
        assert!(!sql.contains("match_player.account_id"));
    }

    #[test]
    fn damage_matrix_selects_matrix_and_slot_heroes() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_player_damage_matrix: true,
                account_ids: Some(vec![848124002]),
                only_filtered_players: true,
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert_valid_sql(&sql);
        assert!(sql.contains("any(slot_hero_ids) as slot_hero_ids"), "{sql}");
        assert!(sql.contains("damage_matrix"), "{sql}");
        assert!(sql.contains("player_slot"), "{sql}");
    }

    #[test]
    fn nested_columns_are_known_by_parent_name() {
        let known = with_nested_parents(vec![
            "team_score".to_owned(),
            "street_brawl_rounds.round_duration_s".to_owned(),
            "street_brawl_rounds.winning_team".to_owned(),
        ]);
        assert!(known.contains("street_brawl_rounds"));
        assert!(known.contains("street_brawl_rounds.winning_team"));
        assert!(known.contains("team_score"));
        assert!(!known.contains("street_brawl"));
    }

    #[test]
    fn players_array_contains_all_players_by_default() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_player_info: true,
                account_ids: Some(vec![848124002]),
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert!(!sql.contains("match_player.account_id IN"));
    }

    #[test]
    fn only_filtered_players_restricts_players_array() {
        for match_ids in [None, Some(vec![1, 2])] {
            let sql = build_query(
                BulkMatchMetadataQuery {
                    include_player_info: true,
                    account_ids: Some(vec![848124002]),
                    only_filtered_players: true,
                    match_ids,
                    limit: 50,
                    ..BulkMatchMetadataQuery::default()
                },
                None,
                &[],
            )
            .expect("query should build");
            assert_valid_sql(&sql);
            assert!(sql.contains("AND match_player.account_id IN (848124002)  GROUP BY"));
        }
    }

    #[test]
    fn only_filtered_players_requires_account_ids() {
        let result = build_query(
            BulkMatchMetadataQuery {
                include_player_info: true,
                only_filtered_players: true,
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        );
        result.unwrap_err();
    }

    #[test]
    fn bounded_hero_filter_without_account_reads_match_player() {
        let build = |min_unix_timestamp| {
            build_query(
                BulkMatchMetadataQuery {
                    include_info: true,
                    hero_ids: Some(vec![13]),
                    min_unix_timestamp,
                    limit: 50,
                    ..BulkMatchMetadataQuery::default()
                },
                None,
                &[],
            )
            .expect("query should build")
        };
        let bounded = build(Some(1_780_256_805));
        assert_valid_sql(&bounded);
        assert!(bounded.contains(
            "SELECT DISTINCT match_id FROM match_player WHERE match_mode IN ('Ranked', 'Unranked') AND 1=1 AND start_time >= 1780256805 AND hero_id IN (13) ORDER BY match_id"
        ));
        assert!(!bounded.contains("player_match_history"));
        let unbounded = build(None);
        assert!(
            unbounded.contains("SELECT match_id FROM player_match_history WHERE hero_id IN (13)")
        );
    }

    #[test]
    fn explicit_match_ids_qualify_every_badge_reference() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_info: true,
                match_ids: Some(vec![123_305_948, 123_280_294]),
                min_average_badge: Some(100),
                max_average_badge: Some(110),
                limit: 50,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");
        assert_valid_sql(&sql);
        assert!(sql.contains(
            "match_player.average_badge >= 100 AND ifNull(match_player.average_badge, 0) >= 100"
        ));
        assert!(sql.contains(
            "match_player.average_badge <= 110 AND ifNull(match_player.average_badge, 0) <= 110"
        ));
        assert!(!sql.contains("ifNull(average_badge"));
    }

    #[test]
    fn advanced_player_filter_subquery_includes_match_filters() {
        let sql = build_query(
            BulkMatchMetadataQuery {
                include_info: true,
                include_player_info: true,
                include_player_items: true,
                game_mode: Some(vec![GameMode::Normal]),
                min_unix_timestamp: Some(1_780_256_805),
                max_unix_timestamp: Some(1_780_270_000),
                min_average_badge: Some(101),
                hero_ids: Some(vec![7]),
                item_filter_hero_id: Some(7),
                include_item_ids: Some(vec![1_282_141_666]),
                order_by: SortKey::AverageBadge,
                limit: 10,
                ..BulkMatchMetadataQuery::default()
            },
            None,
            &[],
        )
        .expect("query should build");

        assert!(sql.contains(
            "SELECT match_id FROM match_player WHERE match_mode IN ('Ranked', 'Unranked') AND game_mode = 1 AND start_time >= 1780256805 AND start_time <= 1780270000 AND average_badge >= 101 AND ifNull(average_badge, 0) >= 101 AND hero_id IN (7) AND hero_id = 7 AND hasAll(items.item_id, [1282141666])"
        ));
    }

    #[test]
    fn protected_accounts_are_replaced_by_zero() {
        for tuple_type in [None, Some("Tuple(account_id UInt32)")] {
            let sql = build_query(
                BulkMatchMetadataQuery {
                    include_player_info: true,
                    extra_match_columns: Some(vec!["account_id".to_owned()]),
                    limit: 50,
                    ..BulkMatchMetadataQuery::default()
                },
                tuple_type,
                &[7, 9],
            )
            .expect("query should build");
            assert_valid_sql(&sql);
            let masked = "if(match_player.account_id IN (7, 9), 0, match_player.account_id)";
            assert_eq!(sql.matches(masked).count(), 2, "{sql}");
            assert!(
                sql.contains(
                    "if(match_player.account_id IN (7, 9), NULL, match_player.hero_build_id)"
                ),
                "{sql}"
            );
        }
    }
}
