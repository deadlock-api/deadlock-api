import assert from "node:assert/strict";
import { test } from "node:test";

import type { ItemWpaStats } from "deadlock_api_client";

import { WPA_MODES, wpaTimingAxis, wpaTimingMinutes, wpaTimingSeries } from "./item-wpa";

function row(item_id: number, bucket: number, wpa: number, half: number): ItemWpaStats {
  return {
    item_id,
    bucket,
    wpa,
    wpa_low: wpa - half,
    wpa_high: wpa + half,
    standard_error: half / 2,
    grade: "unclear",
    purchases: 1000,
    effective_purchases: 900,
  };
}

test("wpaTimingSeries: keeps the picked items in game order and drops steps with a range wider than 5 pp either side", () => {
  const series = wpaTimingSeries(
    [row(1, 20, -0.6, 0.5), row(1, 0, 0.4, 0.4), row(1, 60, 14.8, 16.4), row(2, 10, 1, 0.5), row(3, 0, 1, 1)],
    [1, 2],
  );
  assert.deepEqual([...series.keys()], [1, 2]);
  assert.deepEqual(
    series.get(1)?.map((p) => [p.start, p.minute, p.end]),
    [
      [0, 5, 10],
      [20, 25, 30],
    ],
  );
  assert.deepEqual(series.get(2)?.[0].range, [0.5, 1.5]);
});

test("wpaTimingSeries: gives a picked item without rows an empty series", () => {
  assert.deepEqual(wpaTimingSeries([], [7]).get(7), []);
});

test("wpaTimingAxis: centres on zero and holds every range", () => {
  const points = wpaTimingSeries([row(1, 0, 1, 0.5), row(1, 10, -2.5, 1)], [1]).get(1) ?? [];
  assert.deepEqual(wpaTimingAxis(points), { domain: [-4, 4], ticks: [-4, -3, -2, -1, 0, 1, 2, 3, 4] });
});

test("wpaTimingAxis: steps up on wide ranges and stands at ±1 pp without points", () => {
  const points = wpaTimingSeries([row(1, 0, 4, 4.9)], [1]).get(1) ?? [];
  assert.deepEqual(wpaTimingAxis(points), { domain: [-10, 10], ticks: [-10, -5, 0, 5, 10] });
  assert.deepEqual(wpaTimingAxis([]).domain, [-1, 1]);
});

test("wpaTimingMinutes: runs from the first step's start to the last step's end", () => {
  const points = wpaTimingSeries([row(1, 10, 0, 1), row(2, 40, 0, 1)], [1, 2]);
  assert.deepEqual(wpaTimingMinutes([...points.values()].flat()), { domain: [10, 50], ticks: [10, 20, 30, 40, 50] });
});

test("WPA_MODES: offers the Normal modes that include ranked matches", () => {
  assert.deepEqual(WPA_MODES, ["normal_all", "normal_ranked"]);
});
