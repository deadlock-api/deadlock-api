import type { Hero, Upgrade } from "deadlock_api_client";

import { STARTING_SOULS } from "~/lib/boons";

/**
 * A hero's stats at a point in a build: the base stats grown by the boons its net worth has reached, the shop's
 * investment bonuses, and the always-on ("innate") stats of the items it holds. Conditional and active effects (a
 * headshot proc, an active item, an ability's own stacks) are left out: they depend on how the fight goes, not on the
 * build. The formulas are the game's, as the Deadlock wiki documents them (2026-12):
 *
 * - Max health = (base + boons × per boon) × (1 + Vitality investment % + base health %) + bonus health, then the
 *   max health % of items such as Glass Cannon.
 * - Bullet damage = (base + boons × per boon + spirit power × the hero's spirit scaling) × (1 + weapon damage %), where
 *   weapon damage % is the Weapon investment's plus the items'.
 * - Spirit power = boons × per boon + the Spirit investment's + the items', times (1 + spirit power %).
 * - Resists stack multiplicatively: 1 − (1 − r₁)(1 − r₂)…; fire rate, clip size % and the rest add up.
 */

export type ShopSlot = "weapon" | "vitality" | "spirit";
export const SHOP_SLOTS: readonly ShopSlot[] = ["weapon", "vitality", "spirit"];

/** A hero's primary weapon, as the shot timing needs it. */
export interface WeaponBase {
  /** Damage of one bullet at boon 0. */
  bulletDamage: number;
  /** Bullets (pellets) per shot. */
  bullets: number;
  /** Shots per burst, and the seconds between them. */
  burst: number;
  intraBurst: number;
  /** Seconds from one burst to the next, less the time the burst itself takes. */
  cycle: number;
  /** Shots per magazine. */
  clip: number;
  /** Seconds to reload a whole magazine, or one bullet where `singleReload` is set. */
  reload: number;
  /** Set for weapons that reload a bullet at a time (shotguns): the delay before the first bullet. */
  singleReload: { initialDelay: number } | null;
}

/** What a hero's stats are made of: only the fields the stat sheet reads, so the page does not load the hero list. */
export interface HeroStatBase {
  /** The net worths at which the hero gains each boon (that grows its stats), in order. */
  boonSouls: number[];
  /** What each boon adds: bullet damage, health, spirit power, resists. */
  perBoon: {
    bulletDamage: number;
    health: number;
    spiritPower: number;
    bulletResist: number;
    spiritResist: number;
  };
  start: { maxHealth: number; healthRegen: number; moveSpeed: number; sprintSpeed: number };
  /** Base stats that grow with spirit power (Grey Talon's bullet damage, Haze's ammo), per point of it. */
  spiritScaling: Partial<Record<ScalingStat, number>>;
  /** The shop's bonus for the souls spent in each category: the highest threshold reached counts. */
  investment: Record<ShopSlot, { souls: number; bonus: number }[]>;
  weapon: WeaponBase | null;
}

const SCALING_STATS = [
  "EBulletDamage",
  "EClipSize",
  "EFireRate",
  "EMaxMoveSpeed",
  "ESprintSpeed",
  "EBaseHealthRegen",
  "EBulletArmorDamageReduction",
  "ETechArmorDamageReduction",
] as const;
type ScalingStat = (typeof SCALING_STATS)[number];

/** The item stats the sheet reads: an item's innate properties, by the modifier they provide. */
export const ITEM_MODIFIERS = [
  "MODIFIER_VALUE_WEAPON_DAMAGE_INCREASE",
  "MODIFIER_VALUE_FIRE_RATE",
  "MODIFIER_VALUE_AMMO_CLIP_SIZE",
  "MODIFIER_VALUE_AMMO_CLIP_SIZE_PERCENT",
  "MODIFIER_VALUE_BULLET_LIFESTEAL",
  "MODIFIER_VALUE_HEALTH_MAX",
  "MODIFIER_VALUE_HEALTH_MAX_PERCENT",
  "MODIFIER_VALUE_BASE_HEALTH_PERCENT",
  "MODIFIER_VALUE_HEALTH_REGEN_PER_SECOND",
  "MODIFIER_VALUE_BULLET_ARMOR_DAMAGE_RESIST",
  "MODIFIER_VALUE_TECH_RESIST",
  "MODIFIER_VALUE_MOVEMENT_SPEED_MAX",
  "MODIFIER_VALUE_SPRINT_SPEED_BONUS",
  "MODIFIER_VALUE_TECH_POWER",
  "MODIFIER_VALUE_TECH_POWER_PERCENT",
  "MODIFIER_VALUE_TECH_LIFESTEAL",
  "MODIFIER_VALUE_COOLDOWN_REDUCTION_PERCENTAGE",
  "MODIFIER_VALUE_TECH_RANGE_PERCENT",
  "MODIFIER_VALUE_BONUS_ABILITY_DURATION_PERCENTAGE",
] as const;
export type ItemModifier = (typeof ITEM_MODIFIERS)[number];
export type ItemEffects = Partial<Record<ItemModifier, number>>;

const isItemModifier = (value: unknown): value is ItemModifier => ITEM_MODIFIERS.some((m) => m === value);
const isScalingStat = (value: unknown): value is ScalingStat => SCALING_STATS.some((s) => s === value);
const isShopSlot = (value: unknown): value is ShopSlot => SHOP_SLOTS.some((s) => s === value);

/**
 * The gun's timing and damage from the assets' weapon item (`weapon_info`), read field by field: the item endpoint
 * answers a union of item kinds, and only a weapon carries these.
 */
export function weaponBaseFrom(info: unknown): WeaponBase | null {
  if (typeof info !== "object" || info === null) return null;
  const field = (key: string): unknown => (info as Record<string, unknown>)[key];
  const num = (key: string) => {
    const value = field(key);
    return typeof value === "number" && Number.isFinite(value) ? value : null;
  };
  const bulletDamage = num("bullet_damage");
  const cycle = num("cycle_time");
  const clip = num("clip_size");
  if (!bulletDamage || !cycle || !clip) return null;
  return {
    bulletDamage,
    bullets: Math.max(1, num("bullets") ?? 1),
    burst: Math.max(1, num("burst_shot_count") ?? 1),
    intraBurst: num("intra_burst_cycle_time") ?? 0,
    cycle,
    clip,
    reload: num("reload_duration") ?? 0,
    singleReload:
      field("reload_single_bullets") === true
        ? { initialDelay: num("reload_single_bullets_initial_delay") ?? 0 }
        : null,
  };
}

type HeroStatFields = Pick<
  Hero,
  "level_info" | "standard_level_up_upgrades" | "starting_stats" | "scaling_stats" | "cost_bonuses"
>;

export function heroStatBaseFrom(hero: HeroStatFields, weapon: unknown): HeroStatBase {
  const perLevel = (key: string) => hero.standard_level_up_upgrades[key] ?? 0;
  const boonSouls = Object.entries(hero.level_info)
    .map(([level, info]) => ({ level: Number(level), info }))
    .filter(({ level, info }) => Number.isInteger(level) && info.use_standard_upgrade)
    .sort((a, b) => a.level - b.level)
    .map(({ info }) => info.required_gold + STARTING_SOULS);
  const spiritScaling: HeroStatBase["spiritScaling"] = {};
  for (const [stat, scaling] of Object.entries(hero.scaling_stats)) {
    if (isScalingStat(stat) && scaling.scaling_stat === "ETechPower") spiritScaling[stat] = scaling.scale;
  }
  const investment: HeroStatBase["investment"] = { weapon: [], vitality: [], spirit: [] };
  for (const [slot, tiers] of Object.entries(hero.cost_bonuses ?? {})) {
    if (!isShopSlot(slot)) continue;
    investment[slot] = tiers
      .map((tier) => ({ souls: tier.gold_threshold, bonus: tier.bonus }))
      .sort((a, b) => a.souls - b.souls);
  }
  const stat = (key: keyof Hero["starting_stats"]) => {
    const value = (hero.starting_stats[key] as { value?: unknown } | undefined)?.value;
    return typeof value === "number" ? value : 0;
  };
  return {
    boonSouls,
    perBoon: {
      bulletDamage: perLevel("MODIFIER_VALUE_BASE_BULLET_DAMAGE_FROM_LEVEL"),
      health: perLevel("MODIFIER_VALUE_BASE_HEALTH_FROM_LEVEL"),
      spiritPower: perLevel("MODIFIER_VALUE_TECH_POWER"),
      bulletResist: perLevel("MODIFIER_VALUE_BULLET_ARMOR_DAMAGE_RESIST"),
      spiritResist: perLevel("MODIFIER_VALUE_TECH_RESIST"),
    },
    start: {
      maxHealth: stat("max_health"),
      healthRegen: stat("base_health_regen"),
      moveSpeed: stat("max_move_speed"),
      sprintSpeed: stat("sprint_speed"),
    },
    spiritScaling,
    investment,
    weapon: weaponBaseFrom(weapon),
  };
}

/**
 * An item's always-on stats: the properties of its tooltip's innate section that provide a modifier the sheet reads.
 * The passive and active sections hold what an item does on a condition (a proc, a buff while active), left out.
 */
export function itemEffectsFrom(item: Pick<Upgrade, "properties" | "tooltip_sections">): ItemEffects {
  const effects: ItemEffects = {};
  for (const section of item.tooltip_sections ?? []) {
    if (section.section_type !== "innate") continue;
    for (const attributes of section.section_attributes ?? []) {
      const names = [
        ...(attributes.properties ?? []),
        ...(attributes.elevated_properties ?? []),
        ...(attributes.important_properties ?? []),
      ];
      for (const name of names) {
        const property = item.properties?.[name];
        const modifier = property?.provided_property_type;
        const value = Number.parseFloat(String(property?.value ?? ""));
        if (!isItemModifier(modifier) || !Number.isFinite(value) || value === 0) continue;
        effects[modifier] = (effects[modifier] ?? 0) + value;
      }
    }
  }
  return effects;
}

/** The boons a net worth has reached. */
export function boonsAt(base: Pick<HeroStatBase, "boonSouls">, netWorth: number): number {
  return base.boonSouls.filter((souls) => souls <= netWorth).length;
}

export interface Purchase {
  key: string;
  itemId: number;
  /** When it is bought and sold, in seconds; a purchase not placed in time is never held. */
  boughtAt: number | null;
  soldAt: number | null;
}

/**
 * The purchases held just after `t`: bought by then, not yet sold, and not merged into an upgrade bought by then (an
 * upgrade takes the component it is built from, once).
 */
export function heldAt(
  purchases: readonly Purchase[],
  t: number,
  items: ReadonlyMap<number, { class_name: string; component_items?: string[] | null }>,
): Purchase[] {
  const bought = purchases
    .filter((p) => p.boughtAt != null && p.boughtAt <= t && (p.soldAt == null || p.soldAt > t))
    .sort((a, b) => (a.boughtAt ?? 0) - (b.boughtAt ?? 0));
  const merged = new Set<string>();
  for (const upgrade of bought) {
    for (const component of items.get(upgrade.itemId)?.component_items ?? []) {
      const consumed = bought.find(
        (p) =>
          !merged.has(p.key) &&
          p !== upgrade &&
          (p.boughtAt ?? 0) <= (upgrade.boughtAt ?? 0) &&
          items.get(p.itemId)?.class_name === component,
      );
      if (consumed) merged.add(consumed.key);
    }
  }
  return bought.filter((p) => !merged.has(p.key));
}

export interface HeldItem {
  slot: ShopSlot | null;
  /** Its shop price: what it counts toward its category's investment. */
  price: number;
  effects: ItemEffects;
}

export interface WeaponSheet {
  /** One bullet's damage. */
  bulletDamage: number;
  bullets: number;
  weaponDamagePercent: number;
  fireRatePercent: number;
  shotsPerSecond: number;
  clip: number;
  /** Seconds to reload an empty magazine. */
  reloadTime: number;
  /** Damage of a whole magazine, every bullet hitting. */
  magazineDamage: number;
  /** While the magazine lasts, and over magazines with their reloads. */
  dps: number;
  sustainedDps: number;
  /** Seconds between shots within a burst and from one burst to the next, at this fire rate. */
  timing: { burst: number; intraBurst: number; cycle: number };
}

export interface StatSheet {
  boons: number;
  netWorth: number;
  invested: Record<ShopSlot, number>;
  /** The investment bonus each category gives: weapon damage %, base health %, spirit power. */
  investmentBonus: Record<ShopSlot, number>;
  weapon: WeaponSheet | null;
  maxHealth: number;
  healthRegen: number;
  /** As fractions: 0.3 is 30%. */
  bulletResist: number;
  spiritResist: number;
  bulletLifesteal: number;
  spiritLifesteal: number;
  moveSpeed: number;
  sprintSpeed: number;
  spiritPower: number;
  cooldownReductionPercent: number;
  spiritRangePercent: number;
  abilityDurationPercent: number;
}

const resistOf = (sources: readonly number[]) => 1 - sources.reduce((left, percent) => left * (1 - percent / 100), 1);

/** The bonus of the highest threshold `souls` reaches. */
function investmentBonus(tiers: readonly { souls: number; bonus: number }[], souls: number): number {
  let bonus = 0;
  for (const tier of tiers) if (tier.souls <= souls) bonus = tier.bonus;
  return bonus;
}

export function statSheet(base: HeroStatBase, netWorth: number, items: readonly HeldItem[]): StatSheet {
  const boons = boonsAt(base, netWorth);
  const sum = (modifier: ItemModifier) => items.reduce((total, item) => total + (item.effects[modifier] ?? 0), 0);
  const sources = (modifier: ItemModifier) =>
    items.flatMap((item) => (item.effects[modifier] ? [item.effects[modifier]] : []));
  const invested = { weapon: 0, vitality: 0, spirit: 0 };
  for (const item of items) if (item.slot) invested[item.slot] += item.price;
  const bonus = {
    weapon: investmentBonus(base.investment.weapon, invested.weapon),
    vitality: investmentBonus(base.investment.vitality, invested.vitality),
    spirit: investmentBonus(base.investment.spirit, invested.spirit),
  };
  const scaling = (stat: ScalingStat) => base.spiritScaling[stat] ?? 0;

  const spiritPower =
    (boons * base.perBoon.spiritPower + bonus.spirit + sum("MODIFIER_VALUE_TECH_POWER")) *
    (1 + sum("MODIFIER_VALUE_TECH_POWER_PERCENT") / 100);
  const baseHealth = base.start.maxHealth + boons * base.perBoon.health;
  const maxHealth =
    (baseHealth * (1 + (bonus.vitality + sum("MODIFIER_VALUE_BASE_HEALTH_PERCENT")) / 100) +
      sum("MODIFIER_VALUE_HEALTH_MAX")) *
    (1 + sum("MODIFIER_VALUE_HEALTH_MAX_PERCENT") / 100);

  let weapon: WeaponSheet | null = null;
  if (base.weapon) {
    const w = base.weapon;
    const weaponDamagePercent = bonus.weapon + sum("MODIFIER_VALUE_WEAPON_DAMAGE_INCREASE");
    const bulletDamage =
      (w.bulletDamage + boons * base.perBoon.bulletDamage + spiritPower * scaling("EBulletDamage")) *
      (1 + weaponDamagePercent / 100);
    // Fire rate bonuses add up; the game holds the total above -50%.
    const fireRatePercent = Math.max(-50, sum("MODIFIER_VALUE_FIRE_RATE") + spiritPower * scaling("EFireRate"));
    const speed = 1 + fireRatePercent / 100;
    const clip = Math.max(
      1,
      Math.floor(
        (w.clip + sum("MODIFIER_VALUE_AMMO_CLIP_SIZE") + spiritPower * scaling("EClipSize")) *
          (1 + sum("MODIFIER_VALUE_AMMO_CLIP_SIZE_PERCENT") / 100),
      ),
    );
    const timing = { burst: w.burst, intraBurst: w.intraBurst / speed, cycle: w.cycle / speed };
    const reloadTime = w.singleReload ? w.singleReload.initialDelay + clip * w.reload : w.reload;
    const magazineTime = magazineSeconds(clip, timing);
    const magazineDamage = clip * bulletDamage * w.bullets;
    weapon = {
      bulletDamage,
      bullets: w.bullets,
      weaponDamagePercent,
      fireRatePercent,
      shotsPerSecond: w.burst / (w.burst * timing.intraBurst + timing.cycle),
      clip,
      reloadTime,
      magazineDamage,
      dps: magazineTime > 0 ? magazineDamage / magazineTime : 0,
      sustainedDps: magazineTime + reloadTime > 0 ? magazineDamage / (magazineTime + reloadTime) : 0,
      timing,
    };
  }

  return {
    boons,
    netWorth,
    invested,
    investmentBonus: bonus,
    weapon,
    maxHealth,
    healthRegen:
      base.start.healthRegen +
      sum("MODIFIER_VALUE_HEALTH_REGEN_PER_SECOND") +
      spiritPower * scaling("EBaseHealthRegen"),
    bulletResist: resistOf([
      boons * base.perBoon.bulletResist + spiritPower * scaling("EBulletArmorDamageReduction"),
      ...sources("MODIFIER_VALUE_BULLET_ARMOR_DAMAGE_RESIST"),
    ]),
    spiritResist: resistOf([
      boons * base.perBoon.spiritResist + spiritPower * scaling("ETechArmorDamageReduction"),
      ...sources("MODIFIER_VALUE_TECH_RESIST"),
    ]),
    bulletLifesteal: sum("MODIFIER_VALUE_BULLET_LIFESTEAL") / 100,
    spiritLifesteal: sum("MODIFIER_VALUE_TECH_LIFESTEAL") / 100,
    moveSpeed: base.start.moveSpeed + sum("MODIFIER_VALUE_MOVEMENT_SPEED_MAX") + spiritPower * scaling("EMaxMoveSpeed"),
    sprintSpeed:
      base.start.sprintSpeed + sum("MODIFIER_VALUE_SPRINT_SPEED_BONUS") + spiritPower * scaling("ESprintSpeed"),
    spiritPower,
    cooldownReductionPercent: sum("MODIFIER_VALUE_COOLDOWN_REDUCTION_PERCENTAGE"),
    spiritRangePercent: sum("MODIFIER_VALUE_TECH_RANGE_PERCENT"),
    abilityDurationPercent: sum("MODIFIER_VALUE_BONUS_ABILITY_DURATION_PERCENTAGE"),
  };
}

/** When each shot of a full magazine leaves, from the first at 0, timed as the assets' own weapon DPS times it. */
function shotOffsets(clip: number, timing: WeaponSheet["timing"]): number[] {
  const period = timing.burst * timing.intraBurst + timing.cycle;
  return Array.from({ length: clip }, (_, shot) => {
    const burst = Math.floor(shot / timing.burst);
    return burst * period + (shot % timing.burst) * timing.intraBurst;
  });
}

/** From the first shot of a magazine until the weapon could fire again had it ammo: when the reload starts. */
function magazineSeconds(clip: number, timing: WeaponSheet["timing"]): number {
  const offsets = shotOffsets(clip, timing);
  const last = offsets[offsets.length - 1] ?? 0;
  // After a burst's last shot the weapon waits out the cycle; mid-burst, only for the burst's next shot.
  return last + (clip % timing.burst === 0 ? timing.cycle : timing.intraBurst);
}

/**
 * The damage dealt firing from a full magazine for `seconds`, every bullet hitting a target without resists, with the
 * reloads: a point at the start, at every shot, and at the end, for a step chart.
 */
export function damageOverTime(weapon: WeaponSheet, seconds: number): { t: number; damage: number }[] {
  const offsets = shotOffsets(weapon.clip, weapon.timing);
  const period = magazineSeconds(weapon.clip, weapon.timing) + weapon.reloadTime;
  const shotDamage = weapon.bulletDamage * weapon.bullets;
  const points = [{ t: 0, damage: 0 }];
  let damage = 0;
  // A period of 0 (no reload, no cycle) would never move on: one magazine is all it fires.
  const magazines = period > 0 ? Math.floor(seconds / period) + 1 : 1;
  for (let magazine = 0; magazine < magazines; magazine++) {
    const start = magazine * period;
    for (const offset of offsets) {
      const t = start + offset;
      if (t > seconds) break;
      damage += shotDamage;
      points.push({ t, damage });
    }
  }
  points.push({ t: seconds, damage });
  return points;
}
