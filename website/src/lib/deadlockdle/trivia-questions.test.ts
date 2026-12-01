import assert from "node:assert/strict";
import { test } from "node:test";

import type { Ability } from "deadlock_api_client";

import { FULL_KITS_DATE } from "./roster";
import { hasDisplayName } from "./trivia-questions";

function ability(class_name: string, name: string, ability_type: string): Ability {
  return { class_name, name, ability_type } as Ability;
}

const STONE_FORM = ability("citadel_ability_tengu_stone_form", "Stone Form", "signature");
const PARADOXICAL_SWAP = ability("citadel_ability_chrono_swap", "Paradoxical Swap", "ultimate");
const DASH = ability("citadel_ability_dash", "Dash", "innate");
const ZIPLINE_BOOST = ability("citadel_ability_zipline_boost", "citadel_ability_zipline_boost", "innate");
const ESSENCE_BOMB = ability("ability_blood_bomb", "Essence Bomb", "signature");

test("from FULL_KITS_DATE, citadel_ability_* signatures and ultimates count, shared movement does not", () => {
  assert.equal(hasDisplayName(STONE_FORM, FULL_KITS_DATE), true);
  assert.equal(hasDisplayName(PARADOXICAL_SWAP, FULL_KITS_DATE), true);
  assert.equal(hasDisplayName(DASH, FULL_KITS_DATE), false);
  assert.equal(hasDisplayName(ZIPLINE_BOOST, FULL_KITS_DATE), false);
  assert.equal(hasDisplayName(ESSENCE_BOMB, FULL_KITS_DATE), true);
});

test("days before FULL_KITS_DATE keep the pool they were played with", () => {
  const before = "2026-11-30";
  assert.equal(hasDisplayName(STONE_FORM, before), false);
  assert.equal(hasDisplayName(PARADOXICAL_SWAP, before), false);
  assert.equal(hasDisplayName(DASH, before), false);
  assert.equal(hasDisplayName(ESSENCE_BOMB, before), true);
});
