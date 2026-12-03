import { createServerFn } from "@tanstack/react-start";
import type { Ability, Hero, HeroImages, Upgrade } from "deadlock_api_client";

import { type AbilityScaling, abilityScalingFrom } from "~/lib/ability-scaling";
import { api } from "~/lib/api";
import { type BoonLevel, boonLevelsFrom } from "~/lib/boons";
import { isPlayableHero } from "~/lib/hero-roster";
import { type HeroStatBase, heroStatBaseFrom, type ItemEffects, itemEffectsFrom } from "~/lib/hero-stat-sheet";

// The hero, upgrade and ability lists are preloaded into the HTML of most game-data pages, and the full API answers are
// 1.3 MB, 2 MB and 4 MB of balance tables, tooltips and lore. These lists name the fields the site reads; nothing else leaves the
// Worker, so a field the API adds later doesn't reach the page, and reading one not listed here fails typechecking.
// Deadlockdle and the flashcards read the full answers (`*FullQueryOptions`) on demand.
const HERO_FIELDS = [
  "id",
  "name",
  // `hero_atlas`: the codename the sounds page names a hero's voice lines by.
  "class_name",
  "colors",
  "complexity",
  "development_state",
  "disabled",
  "hero_type",
  // "Strategist", "Focused": the only words the game has for a pre-release hero yet.
  "tags",
] as const satisfies readonly (keyof Hero)[];
const HERO_IMAGE_FIELDS = [
  "hero_card_critical_webp",
  "icon_hero_card",
  "icon_hero_card_webp",
  "icon_image_small",
  "icon_image_small_webp",
  "minimap_image",
  "minimap_image_webp",
  // The portrait of a pre-release hero, which has no hero card yet.
  "top_bar_vertical_image",
  "top_bar_vertical_image_webp",
] as const satisfies readonly (keyof HeroImages)[];
/** Of the 15 `items` slots (weapons, movement, innates) only the four signature abilities are read. */
const HERO_ITEM_SLOTS = new Set(["signature1", "signature2", "signature3", "signature4"]);
const UPGRADE_FIELDS = [
  "id",
  "name",
  "class_name",
  "component_items",
  "cost",
  "disabled",
  "image_webp",
  "item_slot_type",
  "item_tier",
  "shop_image_small",
  "shop_image_webp",
  "shopable",
] as const satisfies readonly (keyof Upgrade)[];

/** Ability icons, names and the class name a hero's signature slot points at; the balance tables stay behind. */
const ABILITY_FIELDS = [
  "id",
  "name",
  "class_name",
  "image",
  "image_webp",
] as const satisfies readonly (keyof Ability)[];

export type SlimHero = Pick<Hero, (typeof HERO_FIELDS)[number]> & {
  images: Pick<HeroImages, (typeof HERO_IMAGE_FIELDS)[number]>;
  items: Hero["items"];
};
export type SlimUpgrade = Pick<Upgrade, (typeof UPGRADE_FIELDS)[number]>;
export type SlimAbility = Pick<Ability, (typeof ABILITY_FIELDS)[number]> & {
  /** 1 plus the ability's upgrade tiers: the points a skill order can spend on it. */
  max_level: number;
};

function pickKeys<T extends object, K extends keyof T>(obj: T, keys: readonly K[]): Pick<T, K> {
  return Object.fromEntries(keys.filter((key) => key in obj).map((key) => [key, obj[key]])) as Pick<T, K>;
}

/**
 * Every hero, pre-release and disabled ones too, with only the fields the site reads; lists of heroes to pick from
 * keep the playable ones (`isPlayableHero`). Runs in the Worker, also for a browser's request.
 */
export const fetchSlimHeroes = createServerFn({ method: "GET" }).handler(async (): Promise<SlimHero[]> => {
  const response = await api.heroes_api.listHeroes({ onlyActive: false });
  return response.data.map((hero) =>
    Object.assign(pickKeys(hero, HERO_FIELDS), {
      images: pickKeys(hero.images, HERO_IMAGE_FIELDS),
      items: Object.fromEntries(Object.entries(hero.items).filter(([slot]) => HERO_ITEM_SLOTS.has(slot))),
    }),
  );
});

/** Shop upgrades with only the fields the site reads. Runs in the Worker, also for a browser's request. */
export const fetchSlimItemUpgrades = createServerFn({ method: "GET" }).handler(async (): Promise<SlimUpgrade[]> => {
  const response = await api.items_api.getItemsByType({ type: "upgrade" });
  return (response.data as Upgrade[]).map((item) => pickKeys(item, UPGRADE_FIELDS));
});

/** Every ability with only the fields the site reads. Runs in the Worker, also for a browser's request. */
export const fetchSlimAbilities = createServerFn({ method: "GET" }).handler(async (): Promise<SlimAbility[]> => {
  const response = await api.items_api.getItemsByType({ type: "ability" });
  return (response.data as Ability[]).map((ability) =>
    Object.assign(pickKeys(ability, ABILITY_FIELDS), { max_level: (ability.upgrades?.length ?? 0) + 1 }),
  );
});

/**
 * The boon table (souls per boon, ability points and unlocks), which every hero shares: from the first playable hero,
 * so the rest of the 1.9 MB hero list stays in the Worker.
 */
export const fetchBoonLevels = createServerFn({ method: "GET" }).handler(async (): Promise<BoonLevel[]> => {
  const response = await api.heroes_api.listHeroes({ onlyActive: true });
  const hero = response.data.find(isPlayableHero);
  return hero ? boonLevelsFrom(hero.level_info) : [];
});

/**
 * What a hero's stats are made of (base stats, boon growth, shop investment bonuses, gun) for the Build Designer's
 * stat sheet: a few hundred bytes instead of the hero list. Runs in the Worker, also for a browser's request.
 */
export const fetchHeroStatBase = createServerFn({ method: "GET" })
  .validator((heroId: number) => heroId)
  .handler(async ({ data: heroId }): Promise<HeroStatBase> => {
    const { data: hero } = await api.heroes_api.getHero({ heroId });
    const weaponClass = hero.items.weapon_primary;
    const weapon = weaponClass ? (await api.items_api.getItem({ idOrClassName: weaponClass })).data : null;
    return heroStatBaseFrom(hero, weapon && "weapon_info" in weapon ? weapon.weapon_info : null);
  });

/**
 * Every shop item's always-on stats by item id, for the stat sheet; items without any are left out. Runs in the
 * Worker, also for a browser's request.
 */
export const fetchItemEffects = createServerFn({ method: "GET" }).handler(
  async (): Promise<Record<number, ItemEffects>> => {
    const response = await api.items_api.getItemsByType({ type: "upgrade" });
    return Object.fromEntries(
      (response.data as Upgrade[])
        .map((item) => [item.id, itemEffectsFrom(item)] as const)
        .filter(([, effects]) => Object.keys(effects).length > 0),
    );
  },
);

/**
 * A hero's four abilities as the stat sheet scales them (damage values with their spirit coefficients, cooldown, what
 * each upgrade tier changes), in slot order: the balance tables of the rest stay in the Worker.
 */
export const fetchHeroAbilityScaling = createServerFn({ method: "GET" })
  .validator((heroId: number) => heroId)
  .handler(async ({ data: heroId }): Promise<AbilityScaling[]> => {
    const [{ data: hero }, { data: heroItems }] = await Promise.all([
      api.heroes_api.getHero({ heroId }),
      api.items_api.getItemsByHeroId({ id: heroId }),
    ]);
    const byClass = new Map(heroItems.map((item) => [item.class_name, item]));
    return [1, 2, 3, 4].flatMap((slot) => {
      const scaling = abilityScalingFrom(byClass.get(hero.items[`signature${slot}`] ?? ""));
      return scaling ? [scaling] : [];
    });
  });
