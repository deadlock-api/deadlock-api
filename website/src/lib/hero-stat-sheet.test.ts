import assert from "node:assert/strict";
import { test } from "node:test";

import {
  boonsAt,
  damageOverTime,
  heldAt,
  type HeroStatBase,
  heroStatBaseFrom,
  itemEffectsFrom,
  statSheet,
  weaponBaseFrom,
} from "./hero-stat-sheet";

// Grey Talon's numbers as the assets have them (2026-12): a 17-round bow firing every 0.6 s.
const WEAPON = {
  bullet_damage: 24.45,
  bullets: 1,
  burst_shot_count: 1,
  intra_burst_cycle_time: 0,
  cycle_time: 0.6,
  clip_size: 17,
  reload_duration: 2.35,
};
const tiers = (bonuses: number[]) =>
  bonuses.map((bonus, i) => ({ gold_threshold: (i + 1) * 800, bonus, percent_on_graph: 7 }));
const HERO = {
  level_info: {
    "1": { required_gold: 0, bonus_currencies: ["EAbilityUnlocks"] },
    "2": { required_gold: 200, use_standard_upgrade: true },
    "3": { required_gold: 500, use_standard_upgrade: true },
    "4": { required_gold: 900, use_standard_upgrade: true },
  },
  standard_level_up_upgrades: {
    MODIFIER_VALUE_BASE_BULLET_DAMAGE_FROM_LEVEL: 0.893,
    MODIFIER_VALUE_BASE_HEALTH_FROM_LEVEL: 40,
    MODIFIER_VALUE_TECH_POWER: 1.6,
  },
  starting_stats: {
    max_health: { value: 740 },
    base_health_regen: { value: 1.5 },
    max_move_speed: { value: 6.3 },
    sprint_speed: { value: 1.6 },
  },
  scaling_stats: { EBulletDamage: { scaling_stat: "ETechPower", scale: 0.08 } },
  cost_bonuses: { weapon: tiers([9, 12]), vitality: tiers([9, 12]), spirit: tiers([7, 11]) },
} as unknown as Parameters<typeof heroStatBaseFrom>[0];

const base: HeroStatBase = heroStatBaseFrom(HERO, WEAPON);

test("boons count from the starting souls on, and only the levels that grow stats", () => {
  assert.deepEqual(base.boonSouls, [800, 1100, 1500]);
  assert.equal(boonsAt(base, 799), 0);
  assert.equal(boonsAt(base, 1100), 2);
  assert.equal(boonsAt(base, 99_999), 3);
});

test("with nothing bought the gun is the assets' own: damage per second as the weapon item reports it", () => {
  const sheet = statSheet(base, 600, []);
  assert.ok(sheet.weapon);
  assert.equal(sheet.weapon.bulletDamage, 24.45);
  assert.ok(Math.abs(sheet.weapon.dps - 40.75) < 1e-9);
  assert.equal(sheet.maxHealth, 740);
  // 17 shots over 10.2 s, then a 2.35 s reload.
  assert.ok(Math.abs(sheet.weapon.sustainedDps - (17 * 24.45) / (10.2 + 2.35)) < 1e-9);
});

test("boons, investment and items combine as the game does", () => {
  const sheet = statSheet(base, 1500, [
    { slot: "vitality", price: 1600, effects: { MODIFIER_VALUE_HEALTH_MAX: 100 } },
    { slot: "weapon", price: 800, effects: { MODIFIER_VALUE_WEAPON_DAMAGE_INCREASE: 8, MODIFIER_VALUE_FIRE_RATE: 10 } },
    { slot: "spirit", price: 800, effects: { MODIFIER_VALUE_TECH_POWER: 10 } },
  ]);
  assert.equal(sheet.boons, 3);
  // (740 + 3 × 40) × (1 + 12%) + 100: the Vitality bonus grows base health only.
  assert.ok(Math.abs(sheet.maxHealth - (860 * 1.12 + 100)) < 1e-9);
  // 3 × 1.6 from boons, 7 from the Spirit investment, 10 from the item.
  assert.ok(Math.abs(sheet.spiritPower - 21.8) < 1e-9);
  assert.ok(sheet.weapon);
  // Base damage grows with boons and with spirit power (0.08 a point), then 9% + 8% weapon damage.
  const expected = (24.45 + 3 * 0.893 + 21.8 * 0.08) * 1.17;
  assert.ok(Math.abs(sheet.weapon.bulletDamage - expected) < 1e-9);
  assert.ok(Math.abs(sheet.weapon.shotsPerSecond - 1.1 / 0.6) < 1e-9);
});

test("resists stack multiplicatively", () => {
  const sheet = statSheet(base, 600, [
    { slot: "vitality", price: 0, effects: { MODIFIER_VALUE_BULLET_ARMOR_DAMAGE_RESIST: 40 } },
    { slot: "vitality", price: 0, effects: { MODIFIER_VALUE_BULLET_ARMOR_DAMAGE_RESIST: 20 } },
  ]);
  assert.ok(Math.abs(sheet.bulletResist - 0.52) < 1e-9);
});

test("an upgrade takes its component's place, and a sold item is gone", () => {
  const items = new Map([
    [1, { class_name: "small", component_items: [] }],
    [2, { class_name: "big", component_items: ["small"] }],
    [3, { class_name: "other", component_items: [] }],
  ]);
  const purchases = [
    { key: "a", itemId: 1, boughtAt: 60, soldAt: null },
    { key: "b", itemId: 3, boughtAt: 120, soldAt: 400 },
    { key: "c", itemId: 2, boughtAt: 300, soldAt: null },
  ];
  assert.deepEqual(
    heldAt(purchases, 200, items).map((p) => p.key),
    ["a", "b"],
  );
  assert.deepEqual(
    heldAt(purchases, 300, items).map((p) => p.key),
    ["b", "c"],
  );
  assert.deepEqual(
    heldAt(purchases, 500, items).map((p) => p.key),
    ["c"],
  );
});

test("damage over time steps at every shot and waits out the reload", () => {
  const weapon = weaponBaseFrom({ ...WEAPON, clip_size: 2, reload_duration: 1 });
  assert.ok(weapon);
  const sheet = statSheet({ ...base, weapon }, 600, []);
  assert.ok(sheet.weapon);
  const shots = damageOverTime(sheet.weapon, 3).slice(1, -1);
  // Shots at 0 and 0.6; the magazine is empty at 1.2, the reload ends at 2.2.
  assert.deepEqual(
    shots.map((p) => Number(p.t.toFixed(3))),
    [0, 0.6, 2.2, 2.8],
  );
  assert.equal(shots.at(-1)?.damage, 4 * 24.45);
});

test("a shotgun reloads a shell at a time", () => {
  const weapon = weaponBaseFrom({
    ...WEAPON,
    clip_size: 9,
    reload_duration: 0.35,
    reload_single_bullets: true,
    reload_single_bullets_initial_delay: 0.7,
  });
  assert.ok(weapon);
  const sheet = statSheet({ ...base, weapon }, 600, []);
  assert.ok(Math.abs((sheet.weapon?.reloadTime ?? 0) - (0.7 + 9 * 0.35)) < 1e-9);
});

test("only an item's innate section counts", () => {
  const effects = itemEffectsFrom({
    properties: {
      BaseAttackDamagePercent: { value: "8", provided_property_type: "MODIFIER_VALUE_WEAPON_DAMAGE_INCREASE" },
      BonusFireRate: { value: "25", provided_property_type: "MODIFIER_VALUE_FIRE_RATE" },
      BonusMoveSpeed: { value: "2.0m", provided_property_type: "MODIFIER_VALUE_MOVEMENT_SPEED_MAX" },
    },
    tooltip_sections: [
      {
        section_type: "innate",
        section_attributes: [{ properties: ["BaseAttackDamagePercent"], elevated_properties: ["BonusMoveSpeed"] }],
      },
      { section_type: "active", section_attributes: [{ properties: ["BonusFireRate"] }] },
    ],
  } as unknown as Parameters<typeof itemEffectsFrom>[0]);
  assert.deepEqual(effects, { MODIFIER_VALUE_WEAPON_DAMAGE_INCREASE: 8, MODIFIER_VALUE_MOVEMENT_SPEED_MAX: 2 });
});
