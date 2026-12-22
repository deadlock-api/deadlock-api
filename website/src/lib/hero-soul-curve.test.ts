import assert from "node:assert/strict";
import { test } from "node:test";

import type { PlayerPerformanceCurvePoint } from "deadlock_api_client";

import {
  buildHeroSoulCurve,
  HERO_SOUL_CURVE_MIN_SAMPLES,
  rankSoulSources,
  selectHeroSoulCheckpoints,
} from "./hero-soul-curve";

function makePoint(
  overrides: Partial<PlayerPerformanceCurvePoint> & { game_time: number },
): PlayerPerformanceCurvePoint {
  return {
    assists_avg: 0,
    assists_std: 0,
    boss_damage_avg: 0,
    boss_damage_std: 0,
    boss_kills_avg: 0,
    boss_kills_std: 0,
    creep_damage_avg: 0,
    creep_damage_std: 0,
    creep_kills_avg: 0,
    creep_kills_std: 0,
    deaths_avg: 0,
    deaths_std: 0,
    denies_avg: 0,
    denies_std: 0,
    game_time_avg: overrides.game_time,
    gold_ability_assassinate_avg: 0,
    gold_ability_assassinate_std: 0,
    gold_assists_avg: 0,
    gold_assists_std: 0,
    gold_boss_avg: 0,
    gold_boss_orb_avg: 0,
    gold_boss_orb_std: 0,
    gold_boss_std: 0,
    gold_breakable_avg: 0,
    gold_breakable_std: 0,
    gold_death_loss_avg: 0,
    gold_death_loss_std: 0,
    gold_denied_avg: 0,
    gold_denied_std: 0,
    gold_item_charity_kettle_avg: 0,
    gold_item_charity_kettle_std: 0,
    gold_item_cultist_sacrifice_avg: 0,
    gold_item_cultist_sacrifice_std: 0,
    gold_item_goose_egg_avg: 0,
    gold_item_goose_egg_std: 0,
    gold_item_naughty_list_avg: 0,
    gold_item_naughty_list_std: 0,
    gold_item_scrooges_ledger_avg: 0,
    gold_item_scrooges_ledger_std: 0,
    gold_item_six_geese_a_laying_avg: 0,
    gold_item_six_geese_a_laying_std: 0,
    gold_item_trophy_collector_avg: 0,
    gold_item_trophy_collector_std: 0,
    gold_lane_creep_avg: 0,
    gold_lane_creep_orbs_avg: 0,
    gold_lane_creep_orbs_std: 0,
    gold_lane_creep_std: 0,
    gold_neutral_creep_avg: 0,
    gold_neutral_creep_orbs_avg: 0,
    gold_neutral_creep_orbs_std: 0,
    gold_neutral_creep_std: 0,
    gold_player_avg: 0,
    gold_player_orbs_avg: 0,
    gold_player_orbs_std: 0,
    gold_player_std: 0,
    gold_team_bonus_avg: 0,
    gold_team_bonus_std: 0,
    gold_treasure_avg: 0,
    gold_treasure_std: 0,
    kills_avg: 0,
    kills_std: 0,
    net_worth_avg: 0,
    net_worth_std: 0,
    neutral_damage_avg: 0,
    neutral_damage_std: 0,
    neutral_kills_avg: 0,
    neutral_kills_std: 0,
    player_barriering_avg: 0,
    player_barriering_std: 0,
    player_damage_avg: 0,
    player_damage_std: 0,
    player_healing_avg: 0,
    player_healing_std: 0,
    samples: 1000,
    self_damage_avg: 0,
    self_damage_std: 0,
    ...overrides,
  };
}

test("buildHeroSoulCurve prepends 0m, filters late/low-sample points, and computes pace and baseline diff", () => {
  const hero = [
    makePoint({ game_time: 180, net_worth_avg: 1800, net_worth_std: 300, samples: 500 }),
    makePoint({ game_time: 540, net_worth_avg: 7200, net_worth_std: 1200, samples: 500 }),
    makePoint({ game_time: 900, net_worth_avg: 15000, net_worth_std: 2000, samples: 500 }),
    // Below sample floor: dropped
    makePoint({ game_time: 2400, net_worth_avg: 52000, net_worth_std: 6000, samples: HERO_SOUL_CURVE_MIN_SAMPLES - 1 }),
    // Beyond 45m cutoff: dropped
    makePoint({ game_time: 3000, net_worth_avg: 70000, net_worth_std: 7000, samples: 500 }),
  ];
  const baseline = [
    makePoint({ game_time: 180, net_worth_avg: 1800, samples: 10000 }),
    makePoint({ game_time: 540, net_worth_avg: 6000, samples: 10000 }),
    makePoint({ game_time: 900, net_worth_avg: 12500, samples: 10000 }),
  ];

  const curve = buildHeroSoulCurve(hero, baseline);
  assert.deepEqual(
    curve.map((p) => p.minute),
    [0, 3, 9, 15],
  );
  assert.equal(curve[0].avg, 0);
  assert.equal(curve[0].baseline, 0);
  assert.equal(curve[0].soulsPerMin, null);
  assert.equal(curve[0].stagePace, null);

  // At 3m: 1800 souls, 600/min cumulative and interval
  assert.equal(curve[1].soulsPerMin, 600);
  assert.equal(curve[1].stagePace, 600);
  assert.equal(curve[1].diff, 0);
  assert.equal(curve[1].diffRatio, 0);

  // At 9m: 7200 vs 6000 (+20%), interval pace (7200 - 1800) / 6 = 900/min
  assert.equal(curve[2].low, 6000);
  assert.equal(curve[2].high, 8400);
  assert.deepEqual(curve[2].band, [6000, 8400]);
  assert.equal(curve[2].diff, 1200);
  assert.ok(Math.abs((curve[2].diffRatio ?? 0) - 0.2) < 1e-9);
  assert.equal(curve[2].soulsPerMin, 800);
  assert.equal(curve[2].stagePace, 900);

  // At 15m: (15000 - 7200) / 6 = 1300/min
  assert.equal(curve[3].stagePace, 1300);
});

test("buildHeroSoulCurve returns empty array when fewer than three valid snapshots exist", () => {
  const short = [
    makePoint({ game_time: 180, net_worth_avg: 1800 }),
    makePoint({ game_time: 360, net_worth_avg: 4000 }),
  ];
  assert.deepEqual(buildHeroSoulCurve(short), []);
  assert.deepEqual(buildHeroSoulCurve(undefined), []);
});

test("buildHeroSoulCurve works cleanly without baseline data and clamps low bound at 0", () => {
  const hero = [
    makePoint({ game_time: 180, net_worth_avg: 500, net_worth_std: 900 }),
    makePoint({ game_time: 360, net_worth_avg: 2000, net_worth_std: 400 }),
    makePoint({ game_time: 540, net_worth_avg: 4500, net_worth_std: 800 }),
  ];
  const curve = buildHeroSoulCurve(hero);
  assert.equal(curve.length, 4);
  assert.equal(curve[0].baseline, null);
  assert.equal(curve[1].low, 0);
  assert.equal(curve[1].high, 1400);
  assert.equal(curve[1].diff, null);
});

test("selectHeroSoulCheckpoints picks only available stage benchmarks", () => {
  const hero = [
    makePoint({ game_time: 180, net_worth_avg: 1800 }),
    makePoint({ game_time: 540, net_worth_avg: 7000 }),
    makePoint({ game_time: 900, net_worth_avg: 15000 }),
    makePoint({ game_time: 1200, net_worth_avg: 22000 }),
  ];
  const checkpoints = selectHeroSoulCheckpoints(buildHeroSoulCurve(hero));
  assert.deepEqual(
    checkpoints.map((c) => c.minute),
    [9, 15, 20],
  );
  assert.equal(checkpoints[1].point.avg, 15000);
});

test("rankSoulSources sorts sources descending and computes shares of total net worth", () => {
  const hero = [
    makePoint({ game_time: 180, net_worth_avg: 1800 }),
    makePoint({ game_time: 540, net_worth_avg: 7000 }),
    makePoint({
      game_time: 900,
      net_worth_avg: 10000,
      gold_lane_creep_avg: 3000,
      gold_lane_creep_orbs_avg: 2000,
      gold_neutral_creep_avg: 2000,
      gold_neutral_creep_orbs_avg: 500,
      gold_breakable_avg: 1000,
    }),
  ];
  const curve = buildHeroSoulCurve(hero);
  const ranked = rankSoulSources(curve[3]);
  assert.equal(ranked[0].group.key, "lane_creeps");
  assert.equal(ranked[0].souls, 5000);
  assert.equal(ranked[0].share, 0.5);
  assert.equal(ranked[1].group.key, "jungle");
  assert.equal(ranked[1].souls, 2500);
  assert.equal(ranked[1].share, 0.25);
  assert.equal(ranked[2].group.key, "breakables");
  assert.equal(ranked[2].souls, 1000);
});
