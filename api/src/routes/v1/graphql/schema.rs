//! GraphQL schema entry point: `QueryRoot.matches`, `QueryRoot.match_players`
//! and friends.

#![expect(
    clippy::unused_async_trait_impl,
    reason = "fires on the async fns the `async_graphql::Enum` derive generates"
)]

use std::sync::Arc;

use async_graphql::extensions::Analyzer;
use async_graphql::{
    Context, EmptyMutation, EmptySubscription, Enum, Object, Result as GqlResult, Schema,
};
use game_assets::versions::heroes::Hero;
use game_assets::versions::items::Item as AssetItem;
use game_assets::versions::ranks::Rank;
use tracing::{Instrument as _, debug, info_span};

use crate::context::AppState;
use crate::routes::v1::assets::common::Language;
use crate::routes::v1::builds::query::BuildsSearchQuerySortBy;
use crate::routes::v1::builds::structs::Build;
use crate::routes::v1::graphql::GraphQLRequestId;
use crate::routes::v1::graphql::assets::{load_heroes, load_items, load_ranks};
use crate::routes::v1::graphql::builds::{HeroBuildWhere, HeroBuildsArgs, load_hero_builds};
use crate::routes::v1::graphql::cost::{self, DEPTH_LIMIT, MAX_LIMIT};
use crate::routes::v1::graphql::filters::{MatchHistoryWhere, MatchPlayerWhere};
use crate::routes::v1::graphql::metrics_ext::MetricsExtension;
use crate::routes::v1::graphql::projection::{
    project_match_history, project_match_players, project_matches,
};
use crate::routes::v1::graphql::salts::{MatchSalts, MatchSaltsWhere, load_match_salts_page};
use crate::routes::v1::graphql::sql::{
    BuildArgs, MatchHistoryBuildArgs, OrderKey, build_match_history_query,
    build_match_players_query, build_matches_query,
};
use crate::routes::v1::graphql::types::{Match, MatchHistoryEntry, MatchPlayer};
use crate::services::ch_cost::TrackedQuery as _;
use crate::services::protected_accounts;

pub(super) fn app_state<'a>(ctx: &'a Context<'_>) -> GqlResult<&'a AppState> {
    ctx.data::<AppState>()
        .map_err(|e| async_graphql::Error::new(format!("Internal: missing AppState: {e:?}")))
}

pub(crate) type GraphQLSchema = Schema<QueryRoot, EmptyMutation, EmptySubscription>;

pub(crate) fn build_schema() -> GraphQLSchema {
    Schema::build(QueryRoot, EmptyMutation, EmptySubscription)
        .limit_depth(DEPTH_LIMIT)
        // Enforces `cost::COMPLEXITY_LIMIT` itself (instead of `limit_complexity`), so rejected
        // queries still report their complexity; registered first so it wraps `Analyzer`.
        .extension(MetricsExtension)
        // No `async_graphql::extensions::Tracing`: its per-field spans were ~7M/h, 99.9% of the
        // GraphQL spans and most of otel_traces. Resolver and dataloader spans stay.
        .extension(Analyzer)
        .finish()
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
pub(super) enum OrderByMatch {
    MatchId,
    StartTime,
    AverageBadge,
}

impl From<OrderByMatch> for OrderKey {
    fn from(v: OrderByMatch) -> Self {
        match v {
            OrderByMatch::MatchId => Self::MatchId,
            OrderByMatch::StartTime => Self::StartTime,
            OrderByMatch::AverageBadge => Self::AverageBadge,
        }
    }
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
pub(super) enum OrderByMatchPlayer {
    MatchId,
    AccountId,
    StartTime,
    LastHits,
    Denies,
    MvpRank,
    PlayerRankInitialDisplayRank,
    PlayerRankInitialFlatProgress,
    PlayerRankFinalFlatProgress,
    PlayerRankDesiredProgressChange,
    PlayerRankInitialCalibrationGames,
    PlayerRankInitialDemotionProtectionGames,
    PlayerRankConsumedDemotionProtection,
    PlayerRankInitialWinStreak,
}

impl From<OrderByMatchPlayer> for OrderKey {
    fn from(v: OrderByMatchPlayer) -> Self {
        match v {
            OrderByMatchPlayer::MatchId => Self::MatchId,
            OrderByMatchPlayer::AccountId => Self::AccountId,
            OrderByMatchPlayer::StartTime => Self::StartTime,
            OrderByMatchPlayer::LastHits => Self::PlayerColumn("last_hits"),
            OrderByMatchPlayer::Denies => Self::PlayerColumn("denies"),
            OrderByMatchPlayer::MvpRank => Self::PlayerColumn("mvp_rank"),
            OrderByMatchPlayer::PlayerRankInitialDisplayRank => {
                Self::PlayerColumn("player_rank_initial_display_rank")
            }
            OrderByMatchPlayer::PlayerRankInitialFlatProgress => {
                Self::PlayerColumn("player_rank_initial_flat_progress")
            }
            OrderByMatchPlayer::PlayerRankFinalFlatProgress => {
                Self::PlayerColumn("player_rank_final_flat_progress")
            }
            OrderByMatchPlayer::PlayerRankDesiredProgressChange => {
                Self::PlayerColumn("player_rank_desired_progress_change")
            }
            OrderByMatchPlayer::PlayerRankInitialCalibrationGames => {
                Self::PlayerColumn("player_rank_initial_calibration_games")
            }
            OrderByMatchPlayer::PlayerRankInitialDemotionProtectionGames => {
                Self::PlayerColumn("player_rank_initial_demotion_protection_games")
            }
            OrderByMatchPlayer::PlayerRankConsumedDemotionProtection => {
                Self::PlayerColumn("player_rank_consumed_demotion_protection")
            }
            OrderByMatchPlayer::PlayerRankInitialWinStreak => {
                Self::PlayerColumn("player_rank_initial_win_streak")
            }
        }
    }
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
pub(super) enum OrderByMatchHistory {
    MatchId,
    AccountId,
    StartTime,
}

impl From<OrderByMatchHistory> for OrderKey {
    fn from(v: OrderByMatchHistory) -> Self {
        match v {
            OrderByMatchHistory::MatchId => Self::MatchId,
            OrderByMatchHistory::AccountId => Self::AccountId,
            OrderByMatchHistory::StartTime => Self::StartTime,
        }
    }
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Debug, Default)]
pub(super) enum OrderDirection {
    #[default]
    Desc,
    Asc,
}

impl OrderDirection {
    pub(super) const fn as_sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

pub(crate) struct QueryRoot;

#[Object(rename_fields = "snake_case", rename_args = "snake_case")]
impl QueryRoot {
    /// Match-grouped query — one node per `match_id` with players aggregated. Players who opted
    /// out of tracking are in `players` with an `account_id` of 0; no filter matches them.
    #[graphql(
        complexity = "cost::matches(where_.as_ref(), order_by, limit, offset, child_complexity)"
    )]
    async fn matches(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "where")] where_: Option<MatchPlayerWhere>,
        order_by: Option<OrderByMatch>,
        order_direction: Option<OrderDirection>,
        #[graphql(default = 100)] limit: u32,
        #[graphql(default = 0)] offset: u32,
    ) -> GqlResult<Vec<Match>> {
        let state = app_state(ctx)?;
        let projection = project_matches(&ctx.look_ahead());
        let excluded_accounts = protected_accounts(state).await?;
        let via_player_match_stats = where_
            .as_ref()
            .and_then(MatchPlayerWhere::player_match_stats_accounts)
            .is_some();
        let filters = where_.map_or_default(|w| w.to_sql_filters());
        let sql = build_matches_query(&BuildArgs {
            projection: &projection,
            filters: &filters,
            order_by: order_by.unwrap_or(OrderByMatch::MatchId).into(),
            order_dir: order_direction.unwrap_or_default(),
            limit: limit.clamp(1, MAX_LIMIT),
            offset,
            via_player_match_stats,
            excluded_accounts: &excluded_accounts,
        });
        let mut matches: Vec<Match> = run_built_query(ctx, "matches", sql).await?;
        for row in &mut matches {
            row.anonymize_players(&excluded_accounts);
        }
        Ok(matches)
    }

    /// Player-row query — one node per (`match_id`, `account_id`). Players who opted out of
    /// tracking are left out.
    #[graphql(
        complexity = "cost::match_players(where_.as_ref(), order_by, limit, offset, child_complexity)"
    )]
    async fn match_players(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "where")] where_: Option<MatchPlayerWhere>,
        order_by: Option<OrderByMatchPlayer>,
        order_direction: Option<OrderDirection>,
        #[graphql(default = 100)] limit: u32,
        #[graphql(default = 0)] offset: u32,
    ) -> GqlResult<Vec<MatchPlayer>> {
        let state = app_state(ctx)?;
        let projection = project_match_players(&ctx.look_ahead());
        let excluded_accounts = protected_accounts(state).await?;
        let via_player_match_stats = where_
            .as_ref()
            .and_then(MatchPlayerWhere::player_match_stats_accounts)
            .is_some();
        let filters = where_.map_or_default(|w| w.to_sql_filters());
        let sql = build_match_players_query(&BuildArgs {
            projection: &projection,
            filters: &filters,
            order_by: order_by.unwrap_or(OrderByMatchPlayer::MatchId).into(),
            order_dir: order_direction.unwrap_or_default(),
            limit: limit.clamp(1, MAX_LIMIT),
            offset,
            via_player_match_stats,
            excluded_accounts: &excluded_accounts,
        });
        run_built_query(ctx, "match_players", sql).await
    }

    /// Player match history — one node per (`account_id`, `match_id`), from the
    /// stored `player_match_history` table (no on-demand Steam fetch). Filter on
    /// `account_id`: without it the query merges the whole table and exceeds the
    /// complexity limit.
    #[graphql(complexity = "cost::match_history(where_.as_ref(), limit, child_complexity)")]
    async fn match_history(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "where")] where_: Option<MatchHistoryWhere>,
        order_by: Option<OrderByMatchHistory>,
        order_direction: Option<OrderDirection>,
        #[graphql(default = 100)] limit: u32,
        #[graphql(default = 0)] offset: u32,
    ) -> GqlResult<Vec<MatchHistoryEntry>> {
        let state = app_state(ctx)?;
        let columns = project_match_history(&ctx.look_ahead());
        let excluded_accounts = protected_accounts(state).await?;
        let filters = where_.map_or_default(|w| w.to_sql_filters());
        let sql = build_match_history_query(&MatchHistoryBuildArgs {
            columns: &columns,
            filters: &filters,
            order_by: order_by.unwrap_or(OrderByMatchHistory::MatchId).into(),
            order_dir: order_direction.unwrap_or_default(),
            limit: limit.clamp(1, MAX_LIMIT),
            offset,
            excluded_accounts: &excluded_accounts,
        });
        run_built_query(ctx, "match_history", sql).await
    }

    /// Stored match salts — one node per `match_id`, the same data as the REST
    /// `/v1/matches/{match_id}/salts` endpoint minus the on-demand Steam fetch.
    /// Ordered by `match_id`. Salts that failed verification are dropped after
    /// paging, so a page can hold slightly fewer than `limit` nodes.
    #[graphql(complexity = "cost::match_salts(where_.as_ref(), limit, child_complexity)")]
    async fn match_salts(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "where")] where_: Option<MatchSaltsWhere>,
        order_direction: Option<OrderDirection>,
        #[graphql(default = 100)] limit: u32,
        #[graphql(default = 0)] offset: u32,
    ) -> GqlResult<Vec<MatchSalts>> {
        load_match_salts_page(
            ctx,
            where_,
            order_direction.unwrap_or_default(),
            limit.clamp(1, MAX_LIMIT),
            offset,
        )
        .await
    }

    /// Hero builds from the stored `hero_builds` table — the same data as the
    /// REST `/v1/builds` search. Every version of a build is returned unless
    /// `where.only_latest` is set.
    #[graphql(complexity = "cost::rows(limit, cost::HERO_BUILD_LOOKUP_UNITS + child_complexity)")]
    async fn hero_builds(
        &self,
        ctx: &Context<'_>,
        #[graphql(name = "where")] where_: Option<HeroBuildWhere>,
        order_by: Option<BuildsSearchQuerySortBy>,
        order_direction: Option<OrderDirection>,
        #[graphql(default = 100)] limit: u32,
        #[graphql(default = 0)] offset: u32,
    ) -> GqlResult<Vec<Build>> {
        load_hero_builds(
            app_state(ctx)?,
            HeroBuildsArgs {
                where_,
                order_by,
                order_direction,
                limit,
                offset,
            },
        )
        .await
    }

    /// All heroes for the given client version (defaults to latest), localized
    /// to `language` (defaults to English). Sourced from the versioned assets,
    /// not `ClickHouse`.
    #[graphql(complexity = "1 + child_complexity / 10")]
    async fn heroes(
        &self,
        ctx: &Context<'_>,
        client_version: Option<u32>,
        language: Option<Language>,
    ) -> GqlResult<Arc<Vec<Hero>>> {
        load_heroes(app_state(ctx)?, client_version, language).await
    }

    /// All items (abilities, weapons, upgrades) for the given client version
    /// (defaults to latest), localized to `language` (defaults to English).
    #[graphql(complexity = "1 + child_complexity")]
    async fn items(
        &self,
        ctx: &Context<'_>,
        client_version: Option<u32>,
        language: Option<Language>,
    ) -> GqlResult<Arc<Vec<AssetItem>>> {
        load_items(app_state(ctx)?, client_version, language).await
    }

    /// All rank tiers for the given client version (defaults to latest),
    /// localized to `language` (defaults to English).
    #[graphql(complexity = "1 + child_complexity / 10")]
    async fn ranks(
        &self,
        ctx: &Context<'_>,
        client_version: Option<u32>,
        language: Option<Language>,
    ) -> GqlResult<Arc<Vec<Rank>>> {
        load_ranks(app_state(ctx)?, client_version, language).await
    }
}

/// The protected accounts, sorted, for [`BuildArgs::excluded_accounts`].
async fn protected_accounts(state: &AppState) -> GqlResult<Vec<u32>> {
    protected_accounts::sorted_protected_accounts(&state.pg_client)
        .await
        .map_err(|e| async_graphql::Error::new(format!("Protected user lookup failed: {e}")))
}

/// Runs the SQL a GraphQL query built, traced and its row count recorded
/// under `operation`. Its `query_id` ties it to the request's `request_logs` row
/// (see [`GraphQLRequestId`]).
pub(super) async fn run_built_query<T>(
    ctx: &Context<'_>,
    operation: &'static str,
    sql: Result<String, core::fmt::Error>,
) -> GqlResult<Vec<T>>
where
    T: serde::de::DeserializeOwned,
{
    let state = app_state(ctx)?;
    let sql = sql.map_err(|e| async_graphql::Error::new(format!("SQL build error: {e}")))?;
    let query_id = ctx
        .data_opt::<GraphQLRequestId>()
        .map(GraphQLRequestId::next_query_id);
    debug!(?sql, operation, ?query_id, "graphql built sql");
    let rows = run_query::<T>(&state.ch_client_ro, &sql, query_id.as_deref())
        .instrument(info_span!("graphql.clickhouse", operation, query_id, sql = %sql))
        .await?;
    record_rows_returned(operation, rows.len());
    Ok(rows)
}

pub(super) fn record_rows_returned(operation: &'static str, rows: usize) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "metric/ratio values are far below f64 precision limits"
    )]
    metrics::histogram!("graphql_rows_returned", "operation" => operation).record(rows as f64);
}

async fn run_query<T>(
    ch_client: &clickhouse::Client,
    sql: &str,
    query_id: Option<&str>,
) -> GqlResult<Vec<T>>
where
    T: serde::de::DeserializeOwned,
{
    let permit = crate::services::ch_admission::acquire()
        .await
        .map_err(|busy| {
            async_graphql::ErrorExtensions::extend_with(
                async_graphql::Error::new(format!("{busy}. Retry in a few seconds.")),
                |_, ext| ext.set("code", "SERVICE_BUSY"),
            )
        })?;
    let mut query = ch_client.query(sql);
    if let Some(query_id) = query_id {
        query = query.with_setting("query_id", query_id);
    }
    let mut lines = query
        .fetch_lines_tracked("JSONEachRow")
        .inspect_err(|e| permit.observe(e))
        .map_err(|e| async_graphql::Error::new(format!("ClickHouse error: {e}")))?;
    let mut out: Vec<T> = Vec::new();
    while let Some(line) = lines
        .next_line()
        .await
        .map_err(|e| async_graphql::Error::new(format!("ClickHouse read error: {e}")))?
    {
        let value: T = serde_json::from_str(&line)
            .map_err(|e| async_graphql::Error::new(format!("Row decode error: {e}")))?;
        out.push(value);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_builds_with_assets() {
        // Panics on duplicate type names / invalid output types.
        let sdl = build_schema().sdl();
        assert!(sdl.contains("type Hero"));
        assert!(sdl.contains("union AssetItem"));
        assert!(sdl.contains("type Rank"));
        assert!(sdl.contains("heroes("));
        assert!(sdl.contains("hero:")); // MatchPlayer.hero enrichment
        assert!(sdl.contains("asset:")); // Item.asset enrichment
        assert!(sdl.contains("type MatchHistoryEntry"));
        assert!(sdl.contains("match_history("));
        assert!(sdl.contains("type SteamProfile"));
        assert!(sdl.contains("steam:")); // MatchPlayer.steam enrichment
        assert!(sdl.contains("type Build"));
        assert!(sdl.contains("hero_builds("));
        assert!(sdl.contains("hero_build:")); // MatchPlayer.hero_build enrichment
        assert!(sdl.contains("author:")); // BuildHero.author enrichment
        assert!(sdl.contains("type MatchSalts"));
        assert!(sdl.contains("match_salts("));
        assert!(sdl.contains("salts:")); // Match / MatchPlayer.salts enrichment
    }

    /// Item and ability ids reach `u32::MAX`, past GraphQL's signed 32-bit `Int` (#732).
    #[test]
    fn item_and_ability_ids_are_uint32() {
        let sdl = build_schema().sdl();
        let field_type = |ty: &str, field: &str| {
            let body = sdl
                .split_once(&format!("type {ty} {{"))
                .and_then(|(_, rest)| rest.split_once('}'))
                .unwrap_or_else(|| panic!("no type {ty}"))
                .0;
            body.lines()
                .find_map(|l| l.trim().strip_prefix(&format!("{field}: ")))
                .unwrap_or_else(|| panic!("no field {ty}.{field}"))
                .to_owned()
        };
        for (ty, field, expected) in [
            ("MatchPlayer", "abilities", "[UInt32!]"),
            ("Item", "item_id", "UInt32"),
            ("Item", "upgrade_id", "UInt32"),
            ("Item", "imbued_ability_id", "UInt32"),
            ("UpgradePurchase", "item_id", "UInt32"),
            ("HeroPopularItem", "item_id", "UInt32!"),
            ("Ability", "id", "UInt32!"),
            ("Weapon", "id", "UInt32!"),
            ("Upgrade", "id", "UInt32!"),
            ("BuildHeroDetailsCategoryAbility", "ability_id", "UInt32!"),
            (
                "BuildHeroDetailsCategoryAbility",
                "imbue_target_ability_id",
                "UInt32",
            ),
            (
                "BuildHeroDetailsAbilityOrderCurrencyChange",
                "ability_id",
                "UInt32!",
            ),
        ] {
            assert_eq!(field_type(ty, field), expected, "{ty}.{field}");
        }
    }
}
