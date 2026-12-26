import assert from "node:assert/strict";
import { test } from "node:test";

import type { PlayerMatchHistoryEntry } from "deadlock_api_client";

import { trackerExport } from "./export";

const entry = (match_id: number, start_time: number, won: boolean) =>
  ({
    match_id,
    start_time,
    hero_id: 17,
    player_team: 0,
    match_result: won ? 0 : 1,
    player_kills: 4,
    player_deaths: 2,
    player_assists: 6,
    net_worth: 30_000,
    last_hits: 100,
    denies: 5,
    match_duration_s: 1800,
  }) as PlayerMatchHistoryEntry;

test("the export survives JSON and holds the filters, totals and matches, newest first", () => {
  const entries = [entry(1, 100, true), entry(2, 200, false)];
  const data = trackerExport(42, { mode: "normal_all", heroId: null, result: "all", minUnixTimestamp: 50 }, entries);
  const parsed = JSON.parse(JSON.stringify(data)) as typeof data;
  assert.equal(parsed.account_id, 42);
  assert.deepEqual(parsed.filters, {
    mode: "normal_all",
    hero_id: null,
    result: "all",
    min_unix_timestamp: 50,
    max_unix_timestamp: null,
  });
  assert.equal(parsed.summary.matches, 2);
  assert.equal(parsed.summary.winrate, 0.5);
  assert.equal(parsed.heroes[0].heroId, 17);
  assert.deepEqual(
    parsed.matches.map((match) => match.match_id),
    [2, 1],
  );
  assert.equal(entries[0].match_id, 1);
});
