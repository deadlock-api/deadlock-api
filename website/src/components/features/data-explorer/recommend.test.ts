import assert from "node:assert/strict";
import { test } from "node:test";

import { parseTime, profileColumns } from "./profile";
import { applyOverride, recommendCharts } from "./recommend";

const kinds = (rows: Record<string, unknown>[]) => {
  const columns = profileColumns(rows);
  return recommendCharts(columns, rows).map((s) => s.kind);
};

test("parseTime reads DuckDB's JSON timestamps as UTC", () => {
  assert.equal(parseTime("2026-12-01 00:00:00+00"), Date.UTC(2026, 11, 1));
  assert.equal(parseTime("2026-12-01T10:30:00Z"), Date.UTC(2026, 11, 1, 10, 30));
  assert.equal(parseTime("2026-12-01"), Date.UTC(2026, 11, 1));
  assert.equal(parseTime("2026-12-01 01:00:00+01:00"), Date.UTC(2026, 11, 1));
  assert.equal(parseTime("Normal"), null);
  assert.equal(parseTime(5), null);
});

test("profile infers types from values and ids from names", () => {
  const columns = profileColumns([
    { day: "2026-12-01 00:00:00+00", hero_id: 1, kills: 3.5, mode: "Normal", won: true, items: [1, 2] },
    { day: "2026-12-02 00:00:00+00", hero_id: 2, kills: null, mode: "Ranked", won: false, items: [] },
  ]);
  assert.deepEqual(
    columns.map((c) => [c.key, c.type, c.role, c.identifier, c.distinct, c.nulls]),
    [
      ["day", "temporal", "dimension", false, 2, 0],
      ["hero_id", "categorical", "dimension", true, 2, 0],
      ["kills", "quantitative", "measure", false, 1, 1],
      ["mode", "categorical", "dimension", false, 2, 0],
      ["won", "boolean", "dimension", false, 2, 0],
      ["items", "nested", "dimension", false, 2, 0],
    ],
  );
});

test("one row of numbers: stat tiles", () => {
  assert.equal(kinds([{ matches: 120, players: 30 }])[0], "stat");
});

test("time + measures: line", () => {
  const rows = [1, 2, 3].map((d) => ({ day: `2026-12-0${d}`, count: d * 10, avg_kills: d }));
  assert.deepEqual(kinds(rows).slice(0, 2), ["line", "bar"]);
});

test("time + few categories + measure: multi-line by category", () => {
  const rows = [1, 2].flatMap((d) => ["Normal", "StreetBrawl"].map((m) => ({ day: `2026-12-0${d}`, mode: m, n: d })));
  const columns = profileColumns(rows);
  const [best] = recommendCharts(columns, rows);
  assert.deepEqual(best, { kind: "line", x: "day", y: ["n"], series: "mode" });
});

test("category + measure: bar", () => {
  const rows = [1, 2, 3].map((h) => ({ hero_id: h, rate_won: 0.5 }));
  assert.equal(kinds(rows)[0], "bar");
});

test("two many-valued categories + measure: heatmap", () => {
  const rows = [];
  for (let a = 1; a <= 12; a++) for (let b = 1; b <= 12; b++) rows.push({ hero_id: a, enemy_id: b, n: a * b });
  assert.equal(kinds(rows)[0], "heatmap");
});

test("category × small category: grouped bar", () => {
  const rows = [];
  for (let a = 1; a <= 12; a++) for (const m of ["A", "B"]) rows.push({ hero_id: a, mode: m, n: a });
  assert.equal(kinds(rows)[0], "grouped-bar");
});

test("raw rows of two numbers: scatter, then histogram", () => {
  const rows = [1, 2, 3, 3].map((k) => ({ kills: k, net_worth: k * 1000, hero_id: k % 2 }));
  const columns = profileColumns(rows);
  const specs = recommendCharts(columns, rows);
  assert.deepEqual(specs[0], { kind: "scatter", x: "kills", y: ["net_worth"], series: "hero_id" });
  assert.ok(specs.some((s) => s.kind === "histogram"));
});

test("raw rows of one number: histogram", () => {
  assert.equal(kinds([1, 2, 2, 5].map((k) => ({ kills: k })))[0], "histogram");
});

test("text only, or empty: table", () => {
  assert.deepEqual(kinds([{ name: "a" }, { name: "b" }]), ["table"]);
  assert.deepEqual(kinds([]), ["table"]);
});

test("overrides apply only where they fit", () => {
  const rows = [1, 2, 3].map((h) => ({ hero_id: h, a: h, b: h * 2 }));
  const columns = profileColumns(rows);
  const [bar] = recommendCharts(columns, rows);
  assert.deepEqual(applyOverride(bar, { y: ["b"] }, columns).y, ["b"]);
  assert.deepEqual(applyOverride(bar, { y: ["hero_id"] }, columns).y, bar.y);
  assert.equal(applyOverride(bar, { x: "nope" }, columns).x, "hero_id");
});
