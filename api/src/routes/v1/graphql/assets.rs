//! GraphQL enrichment resolvers: top-level `heroes`/`items`/`ranks` queries,
//! nested `MatchPlayer.hero` / `Item.asset` asset enrichment, and the
//! `MatchPlayer.steam` profile / `MatchPlayer.hero_build` / `salts` enrichment.

use std::sync::Arc;

use async_graphql::{ComplexObject, Context, Result as GqlResult};
use clickhouse_utils::BatchError;
use game_assets::graphql::UInt32;
use game_assets::versions::error::AssetsError;
use game_assets::versions::heroes::{Hero, fetch_heroes};
use game_assets::versions::items::{Item as AssetItem, fetch_items};
use game_assets::versions::ranks::{Rank, fetch_ranks};
use object_store::aws::AmazonS3;

use crate::context::AppState;
use crate::routes::v1::assets::common::{AssetsQuery, Language, load_localized};
use crate::routes::v1::builds::structs::Build;
use crate::routes::v1::graphql::builds::load_hero_build;
use crate::routes::v1::graphql::cost;
use crate::routes::v1::graphql::salts::{MatchSalts, load_match_salts};
use crate::routes::v1::graphql::schema::app_state;
use crate::routes::v1::graphql::types::{
    Item as GameplayItem, Match, MatchHistoryEntry, MatchPlayer, SteamProfile, UpgradePurchase,
};
use crate::services::protected_accounts::is_protected;

/// Resolve version + language and run a cached asset builder, mapping the
/// REST-layer error into a GraphQL error. Reuses [`load_localized`].
async fn load_asset<T>(
    state: &AppState,
    client_version: Option<u32>,
    language: Option<Language>,
    label: &'static str,
    fetch: impl AsyncFnOnce(&AmazonS3, u32, &str) -> Result<T, AssetsError>,
) -> GqlResult<T> {
    let query = AssetsQuery {
        language,
        client_version,
    };
    load_localized(state, &query, label, fetch)
        .await
        .map_err(|e| async_graphql::Error::new(e.to_string()))
}

pub(super) async fn load_heroes(
    state: &AppState,
    client_version: Option<u32>,
    language: Option<Language>,
) -> GqlResult<Arc<Vec<Hero>>> {
    load_asset(state, client_version, language, "heroes", fetch_heroes).await
}

pub(super) async fn load_items(
    state: &AppState,
    client_version: Option<u32>,
    language: Option<Language>,
) -> GqlResult<Arc<Vec<AssetItem>>> {
    load_asset(state, client_version, language, "items", fetch_items).await
}

pub(super) async fn load_ranks(
    state: &AppState,
    client_version: Option<u32>,
    language: Option<Language>,
) -> GqlResult<Arc<Vec<Rank>>> {
    load_asset(state, client_version, language, "ranks", fetch_ranks).await
}

/// Hero asset with this id (latest version, English) for the nested `hero`
/// resolvers.
pub(super) async fn find_hero(ctx: &Context<'_>, hero_id: u32) -> GqlResult<Option<Hero>> {
    let heroes = load_heroes(app_state(ctx)?, None, None).await?;
    Ok(heroes.iter().find(|h| h.id == hero_id).cloned())
}

/// Item asset with this id (latest version, English) for the nested `asset`
/// resolvers.
pub(super) async fn find_item(ctx: &Context<'_>, item_id: u32) -> GqlResult<Option<AssetItem>> {
    let items = load_items(app_state(ctx)?, None, None).await?;
    Ok(items.iter().find(|i| i.id() == item_id).cloned())
}

/// A batcher lookup for the nested resolvers: a 404 is `None`.
pub(super) fn found<T>(result: Result<T, BatchError>) -> GqlResult<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(BatchError::NotFound) => Ok(None),
        Err(e) => Err(async_graphql::Error::new(e.to_string())),
    }
}

#[ComplexObject(rename_fields = "snake_case")]
impl Match {
    /// Stored salts of this match (no on-demand Steam fetch). `null` when none
    /// are stored.
    #[graphql(complexity = "cost::SALTS_LOOKUP_UNITS + child_complexity")]
    async fn salts(&self, ctx: &Context<'_>) -> GqlResult<Option<MatchSalts>> {
        let Some(match_id) = self.match_id else {
            return Ok(None);
        };
        load_match_salts(app_state(ctx)?, match_id).await
    }
}

#[ComplexObject(rename_fields = "snake_case")]
impl MatchPlayer {
    /// The `items.item_id` entries that are abilities.
    #[graphql(complexity = 15)]
    async fn abilities(&self) -> Option<Vec<UInt32>> {
        self.abilities
            .as_ref()
            .map(|ids| ids.iter().copied().map(UInt32).collect())
    }

    /// Hero asset metadata for this player's `hero_id` (latest version, English).
    async fn hero(&self, ctx: &Context<'_>) -> GqlResult<Option<Hero>> {
        let Some(id) = self.hero_id else {
            return Ok(None);
        };
        find_hero(ctx, id).await
    }

    /// Stored Steam profile for this player's `account_id` (no live Steam
    /// fetch). `null` for protected users and accounts without a stored
    /// profile.
    #[graphql(complexity = "cost::STEAM_LOOKUP_UNITS + child_complexity")]
    async fn steam(&self, ctx: &Context<'_>) -> GqlResult<Option<SteamProfile>> {
        // 0: a protected user, see `Match::anonymize_players`.
        let Some(account_id) = self.account_id.filter(|id| *id != 0) else {
            return Ok(None);
        };
        load_steam_profile(app_state(ctx)?, account_id).await
    }

    /// Latest stored version of the build this player used, matched on
    /// (`hero_id`, `hero_build_id`). `null` when the build is not in the
    /// database.
    #[graphql(complexity = "cost::HERO_BUILD_LOOKUP_UNITS + child_complexity")]
    async fn hero_build(&self, ctx: &Context<'_>) -> GqlResult<Option<Build>> {
        let (Some(hero_id), Some(build_id)) = (self.hero_id, self.hero_build_id) else {
            return Ok(None);
        };
        load_hero_build(ctx, hero_id, build_id).await
    }

    /// Stored salts of this player's match (no on-demand Steam fetch). `null`
    /// when none are stored.
    #[graphql(complexity = "cost::SALTS_LOOKUP_UNITS + child_complexity")]
    async fn salts(&self, ctx: &Context<'_>) -> GqlResult<Option<MatchSalts>> {
        let Some(match_id) = self.match_id else {
            return Ok(None);
        };
        load_match_salts(app_state(ctx)?, match_id).await
    }
}

/// Stored Steam profile lookup shared by the nested `steam` / `author`
/// resolvers: `None` for protected users and missing profiles.
pub(super) async fn load_steam_profile(
    state: &AppState,
    account_id: u32,
) -> GqlResult<Option<SteamProfile>> {
    if is_protected(&state.pg_client, account_id)
        .await
        .map_err(|e| async_graphql::Error::new(format!("Protected user lookup failed: {e}")))?
    {
        return Ok(None);
    }
    Ok(found(state.batchers.steam_profile_graphql.load(account_id).await)?.map(Into::into))
}

#[ComplexObject(rename_fields = "snake_case")]
impl MatchHistoryEntry {
    /// Hero asset metadata for this entry's `hero_id` (latest version, English).
    async fn hero(&self, ctx: &Context<'_>) -> GqlResult<Option<Hero>> {
        let Some(id) = self.hero_id else {
            return Ok(None);
        };
        find_hero(ctx, id).await
    }
}

#[ComplexObject(rename_fields = "snake_case")]
impl GameplayItem {
    async fn item_id(&self) -> Option<UInt32> {
        self.item_id.map(UInt32)
    }

    async fn upgrade_id(&self) -> Option<UInt32> {
        self.upgrade_id.map(UInt32)
    }

    async fn imbued_ability_id(&self) -> Option<UInt32> {
        self.imbued_ability_id.map(UInt32)
    }

    /// Catalog asset for this purchased item, matched by `item_id` then `upgrade_id`.
    async fn asset(&self, ctx: &Context<'_>) -> GqlResult<Option<AssetItem>> {
        let Some(id) = self.item_id.or(self.upgrade_id) else {
            return Ok(None);
        };
        find_item(ctx, id).await
    }
}

#[ComplexObject(rename_fields = "snake_case")]
impl UpgradePurchase {
    async fn item_id(&self) -> Option<UInt32> {
        self.item_id.map(UInt32)
    }
}
