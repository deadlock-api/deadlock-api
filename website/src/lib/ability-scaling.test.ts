import assert from "node:assert/strict";
import { test } from "node:test";

import { abilityAt, abilityScalingFrom, abilityTiersAt } from "./ability-scaling";

// Haze's Sleep Dagger and Fixation as the assets have them (2026-12), trimmed to the fields read.
const SLEEP_DAGGER = {
  id: 1,
  name: "Sleep Dagger",
  properties: {
    AbilityCooldown: { value: 30 },
    Damage: {
      value: 65,
      label: "Damage",
      scale_function: { class_name: "scale_function_tech_damage", stat_scale: 2.2 },
    },
    SleepDuration: { value: 2.75, scale_function: { class_name: "scale_function_single_stat" } },
  },
  upgrades: [
    { property_upgrades: [{ name: "BulletResistReduction", bonus: -10 }] },
    { property_upgrades: [{ name: "SleepDuration", bonus: "1" }] },
    { property_upgrades: [{ name: "AbilityCooldown", bonus: -17 }] },
  ],
};
const FIXATION = {
  id: 2,
  name: "Fixation",
  properties: {
    ProcDamage: { value: 0, label: "Spirit Damage", scale_function: { class_name: "scale_function_tech_damage" } },
  },
  upgrades: [
    {
      property_upgrades: [
        { name: "ProcDamage", bonus: 40 },
        { name: "ProcDamage", bonus: 0.8, scale_stat_filter: "ETechPower", upgrade_type: "EAddToScale" },
      ],
    },
  ],
};

test("damage grows with spirit power by its coefficient; cooldown reduction shortens the cooldown", () => {
  const dagger = abilityScalingFrom(SLEEP_DAGGER);
  assert.ok(dagger);
  assert.deepEqual(abilityAt(dagger, 0, 100, 10), {
    cooldown: 27,
    values: [{ key: "Damage", label: "Damage", postfix: "", value: 285 }],
  });
  // The third tier takes 17 s off the base cooldown, before the reduction.
  assert.ok(Math.abs((abilityAt(dagger, 3, 0, 10).cooldown ?? 0) - 11.7) < 1e-9);
});

test("a damage only an upgrade adds shows from that tier on, with the coefficient it adds", () => {
  const fixation = abilityScalingFrom(FIXATION);
  assert.ok(fixation);
  assert.deepEqual(abilityAt(fixation, 0, 50, 0).values, []);
  assert.equal(abilityAt(fixation, 1, 50, 0).values[0]?.value, 80);
  assert.equal(abilityAt(fixation, 1, 50, 0).cooldown, null);
});

test("the skill order unlocks an ability with its first point and upgrades it with each later one", () => {
  const skills = [
    { abilityId: 1, at: 0 },
    { abilityId: 2, at: 60 },
    { abilityId: 1, at: 120 },
    { abilityId: 1, at: 400 },
  ];
  assert.deepEqual(
    [...abilityTiersAt(skills, 130)],
    [
      [1, 1],
      [2, 0],
    ],
  );
  assert.equal(abilityTiersAt(skills, 30).get(2), undefined);
});
