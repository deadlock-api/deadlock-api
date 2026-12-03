import { type QueryClient, queryOptions } from "@tanstack/react-query";
import type { Ability, Hero, Upgrade, Weapon } from "deadlock_api_client";

import { CACHE_DURATIONS } from "~/constants/cache";
import { api } from "~/lib/api";
import {
  fetchBoonLevels,
  fetchHeroAbilityScaling,
  fetchHeroStatBase,
  fetchItemEffects,
  fetchSlimAbilities,
  fetchSlimHeroes,
  fetchSlimItemUpgrades,
  type SlimAbility,
  type SlimHero,
  type SlimUpgrade,
} from "~/lib/asset-fns";
import { buffInfoByType } from "~/lib/buffs";
import { isPlayableHero } from "~/lib/hero-roster";
import { isShopableItem } from "~/lib/item-roster";
import type { PeriodLists } from "~/lib/period";
import { catchPrefetch, ensureCached } from "~/lib/prefetch-safe";
import { type SeasonInfo, toSeasons } from "~/lib/seasons";

import { CURATED_PATCH_LIST, patchListQueryOptions } from "./patch-list-query";
import { queryKeys } from "./query-keys";

export type { SlimAbility, SlimHero, SlimUpgrade };

/** Every hero, pre-release and disabled ones too: the games keep the playable ones. */
async function fetchHeroes(): Promise<Hero[]> {
  const response = await api.heroes_api.listHeroes({ onlyActive: false });
  return response.data;
}

async function fetchItemUpgrades(): Promise<Upgrade[]> {
  const response = await api.items_api.getItemsByType({ type: "upgrade" });
  return response.data as Upgrade[];
}

export const heroesQueryOptions = queryOptions({
  queryKey: queryKeys.assets.heroes(),
  queryFn: () => fetchSlimHeroes(),
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** The heroes anyone can pick in matchmaking, from the same cache entry as `heroesQueryOptions`. */
export const playableHeroesQueryOptions = queryOptions({
  ...heroesQueryOptions,
  select: (heroes: SlimHero[]) => filterPlayableHeroes(heroes),
});

export const heroesFullQueryOptions = queryOptions({
  queryKey: queryKeys.assets.heroesFull(),
  queryFn: fetchHeroes,
  staleTime: CACHE_DURATIONS.FOREVER,
});

export const itemUpgradesQueryOptions = queryOptions({
  queryKey: queryKeys.assets.itemUpgrades(),
  queryFn: () => fetchSlimItemUpgrades(),
  staleTime: CACHE_DURATIONS.FOREVER,
});

export const itemUpgradesFullQueryOptions = queryOptions({
  queryKey: queryKeys.assets.itemUpgradesFull(),
  queryFn: fetchItemUpgrades,
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** One item with its description and tooltip sections, which the list queries strip. */
export function itemQueryOptions(itemId: number) {
  return queryOptions({
    queryKey: queryKeys.assets.item(itemId),
    queryFn: async () => {
      const response = await api.items_api.getItem({ idOrClassName: String(itemId) });
      // Corrupted items are gone from the game (last bought 2026-10-04) and nothing reads their bonuses; dropping them
      // keeps them out of the item page's HTML.
      const { corrupted_info: _corrupted, ...item } = response.data as Upgrade;
      return item;
    },
    staleTime: CACHE_DURATIONS.FOREVER,
  });
}

export const abilitiesQueryOptions = queryOptions({
  queryKey: queryKeys.assets.abilities(),
  queryFn: () => fetchSlimAbilities(),
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** Every ability with its descriptions, properties and weapon info, which `abilitiesQueryOptions` strips. */
export const abilitiesFullQueryOptions = queryOptions({
  queryKey: queryKeys.assets.abilitiesFull(),
  queryFn: async () => {
    const response = await api.items_api.getItemsByType({ type: "ability" });
    return response.data as Ability[];
  },
  staleTime: CACHE_DURATIONS.FOREVER,
});

/**
 * The heroes' guns by class name ("citadel_weapon_gigawatt_set" is Seven's Cold Calculus): only the name and the hero
 * are kept, not the weapon stats.
 */
export const weaponsQueryOptions = queryOptions({
  queryKey: queryKeys.assets.weapons(),
  queryFn: async () => {
    const response = await api.items_api.getItemsByType({ type: "weapon" });
    return (response.data as Weapon[]).map(({ id, class_name, name, hero }) => ({ id, class_name, name, hero }));
  },
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** Every NPC unit (troopers, guardians, walkers, bosses) with its stats. */
export const npcUnitsQueryOptions = queryOptions({
  queryKey: queryKeys.assets.npcUnits(),
  queryFn: async () => {
    const response = await api.npc_units_api.listNpcUnits();
    return response.data;
  },
  staleTime: CACHE_DURATIONS.FOREVER,
});

/**
 * Pickup entities (power-ups, permanent buffs) by class name, for the names, units and graph colors of the buff
 * analytics. Everything else the misc entities carry (spawners, shop triggers) is dropped.
 */
export const buffInfoQueryOptions = queryOptions({
  queryKey: queryKeys.assets.miscEntities(),
  queryFn: async () => {
    const response = await api.misc_entities_api.listMiscEntities();
    // Plain data in the cache (it may be dehydrated into the page); the lookup map is built in `select`.
    return response.data
      .filter((entity) => entity.name || entity.buff_type_name)
      .map(({ class_name, name, buff_type_name, buff_type_value_unit, buff_type_graph_color }) => ({
        class_name,
        name,
        buff_type_name,
        buff_type_value_unit,
        buff_type_graph_color,
      }));
  },
  select: buffInfoByType,
  staleTime: CACHE_DURATIONS.FOREVER,
});

/**
 * The shop price of an item by its tier (index 1 is tier 1), from the generic data. Only this list is kept, so a page
 * that preloads it does not carry the rest of the generic data into its HTML.
 */
export const itemPricePerTierQueryOptions = queryOptions({
  queryKey: queryKeys.assets.itemPricePerTier(),
  queryFn: async () => (await api.generic_data_api.getGenericData()).data.item_price_per_tier ?? [],
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** The souls each boon takes and the ability points and unlocks it brings, the same for every hero. */
export const boonLevelsQueryOptions = queryOptions({
  queryKey: queryKeys.assets.boonLevels(),
  queryFn: () => fetchBoonLevels(),
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** What a hero's stats are made of, for the Build Designer's stat sheet. */
export function heroStatBaseQueryOptions(heroId: number) {
  return queryOptions({
    queryKey: queryKeys.assets.heroStatBase(heroId),
    queryFn: () => fetchHeroStatBase({ data: heroId }),
    staleTime: CACHE_DURATIONS.FOREVER,
  });
}

/** A hero's four abilities with their damage scaling and upgrades, for the Build Designer's stat sheet. */
export function heroAbilityScalingQueryOptions(heroId: number) {
  return queryOptions({
    queryKey: queryKeys.assets.heroAbilityScaling(heroId),
    queryFn: () => fetchHeroAbilityScaling({ data: heroId }),
    staleTime: CACHE_DURATIONS.FOREVER,
  });
}

/** Every shop item's always-on stats by item id, for the Build Designer's stat sheet. */
export const itemEffectsQueryOptions = queryOptions({
  queryKey: queryKeys.assets.itemEffects(),
  queryFn: () => fetchItemEffects(),
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** The style tags an author can give a build ("Spirit", "For New Players"); a build's other tags are item and ability ids. */
export const buildTagsQueryOptions = queryOptions({
  queryKey: queryKeys.assets.buildTags(),
  queryFn: async () => (await api.build_tags_api.listBuildTags()).data,
  staleTime: CACHE_DURATIONS.FOREVER,
});

export const rankedSeasonsQueryOptions = queryOptions({
  queryKey: queryKeys.assets.rankedSeasons(),
  queryFn: async () => {
    const response = await api.ranked_seasons_api.listRankedSeasons();
    return response.data;
  },
  // Transform in `select`, not in `queryFn`: the cache (and the dehydrated HTML) keeps the API's plain numbers, which
  // `toSeasons` turns into dates on each side.
  select: toSeasons,
  staleTime: CACHE_DURATIONS.FOREVER,
});

/** Loader-side counterpart of `useSeasons`. Falls back to no seasons if the endpoint is unavailable. */
export async function loadSeasons(queryClient: QueryClient): Promise<SeasonInfo[]> {
  // `query()` applies `select`, so this already is `toSeasons` of the cached response.
  const seasons = await catchPrefetch(ensureCached(queryClient, rankedSeasonsQueryOptions));
  return seasons ?? [];
}

/**
 * Loader-side counterpart of `usePeriodLists`: the patches and seasons a date filter's period resolves against, with
 * the curated patches if the feed is unavailable.
 */
export async function loadPeriodLists(queryClient: QueryClient): Promise<PeriodLists> {
  const [seasons, patches] = await Promise.all([
    loadSeasons(queryClient),
    catchPrefetch(ensureCached(queryClient, patchListQueryOptions)),
  ]);
  return { seasons, patches: patches ?? CURATED_PATCH_LIST };
}

/** The heroes anyone can pick in matchmaking: the hero lists also hold pre-release and disabled ones. */
export function filterPlayableHeroes<T extends SlimHero>(heroes: T[]): T[] {
  return heroes.filter(isPlayableHero);
}

export function filterShopableItems<T extends SlimUpgrade>(items: T[]): T[] {
  return items.filter(isShopableItem);
}
