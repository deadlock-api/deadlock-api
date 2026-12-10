import assert from "node:assert/strict";
import { test } from "node:test";

import { compileSpec, quoteIdent, quoteString } from "./compile";
import { classifyType, explorerTables, type ExplorerTable, toExplorerColumn } from "./schema";
import { defaultSpec, parseSpec, type QuerySpec } from "./spec";

const TABLE: ExplorerTable = {
  name: "match_player",
  large: true,
  timeColumn: "start_time",
  columns: [
    { name: "match_id", type: "UInt64" },
    { name: "start_time", type: "DateTime" },
    { name: "game_mode", type: "Enum8('Invalid' = 0, 'Normal' = 1, 'StreetBrawl' = 4)" },
    { name: "hero_id", type: "UInt8" },
    { name: "kills", type: "UInt32" },
    { name: "won", type: "Bool" },
    { name: "average_badge", type: "Nullable(UInt32)" },
    { name: "stats.kills", type: "Array(UInt32)" },
    { name: "name", type: "String" },
  ].map(toExplorerColumn),
};

const spec = (patch: Partial<QuerySpec>): QuerySpec => ({ ...defaultSpec("match_player"), ...patch });

test("types: ids are categories, enums keep their values, wrappers unwrap", () => {
  const byName = Object.fromEntries(TABLE.columns.map((c) => [c.name, c]));
  assert.equal(byName.hero_id.type, "categorical");
  assert.equal(byName.hero_id.identifier, true);
  assert.equal(byName.hero_id.storage, "number");
  assert.equal(byName.kills.type, "quantitative");
  assert.deepEqual(byName.game_mode.enumValues, ["Invalid", "Normal", "StreetBrawl"]);
  assert.equal(byName.average_badge.type, "quantitative");
  assert.equal(byName["stats.kills"].type, "nested");
  assert.equal(byName.won.type, "boolean");
  assert.equal(classifyType("TIMESTAMP WITH TIME ZONE").type, "temporal");
  assert.equal(classifyType("UINTEGER[]").storage, "list");
  assert.equal(classifyType("MAP(UINTEGER, INTEGER)").type, "nested");
  assert.equal(classifyType("UBIGINT").type, "quantitative");
});

test("quoting escapes quotes", () => {
  assert.equal(quoteIdent('a"b'), '"a""b"');
  assert.equal(quoteString("O'Brien"), "'O''Brien'");
});

test("hero win rate over the last week", () => {
  const result = compileSpec(
    spec({
      filters: [{ column: "start_time", op: "last_days", values: ["7"] }],
      groupBy: [{ column: "hero_id" }],
      measures: [{ agg: "rate", column: "won" }, { agg: "count" }],
    }),
    TABLE,
  );
  assert.ok(result.ok);
  assert.equal(
    result.sql,
    [
      'SELECT "hero_id", avg("won"::INTEGER) AS "rate_won", count(*) AS "count"',
      'FROM "match_player"',
      'WHERE "start_time" >= now() - INTERVAL 7 DAY',
      "GROUP BY ALL",
      'ORDER BY "rate_won" DESC',
      "LIMIT 1000",
    ].join("\n"),
  );
  assert.deepEqual(
    result.columns.map((c) => [c.key, c.type, c.role, c.identifier, c.format]),
    [
      ["hero_id", "categorical", "dimension", true, undefined],
      ["rate_won", "quantitative", "measure", false, "percent"],
      ["count", "quantitative", "measure", false, undefined],
    ],
  );
});

test("time buckets and bins, ordered by time", () => {
  const result = compileSpec(
    spec({
      filters: [],
      groupBy: [
        { column: "start_time", bucket: "week" },
        { column: "kills", bin: 5 },
      ],
      measures: [{ agg: "count" }],
    }),
    TABLE,
  );
  assert.ok(result.ok);
  assert.match(result.sql, /date_trunc\('week', "start_time"\) AS "start_time_week"/);
  assert.match(result.sql, /floor\("kills" \/ 5\) \* 5 AS "kills_bin"/);
  assert.match(result.sql, /ORDER BY "start_time_week" ASC/);
});

test("filters: every operator, dotted names, escaped values", () => {
  const result = compileSpec(
    spec({
      filters: [
        { column: "game_mode", op: "in", values: ["Normal", "Street'Brawl"] },
        { column: "kills", op: "between", values: ["1", "10"] },
        { column: "won", op: "eq", values: ["true"] },
        { column: "start_time", op: "gte", values: ["2026-12-01"] },
        { column: "average_badge", op: "is_null", values: [] },
        { column: "name", op: "contains", values: ["x'"] },
        { column: "hero_id", op: "not_in", values: ["1", "2"] },
      ],
      groupBy: [],
      measures: [{ agg: "avg_len", column: "stats.kills" }],
    }),
    TABLE,
  );
  assert.ok(result.ok, result.ok ? "" : result.error);
  assert.match(result.sql, /"game_mode" IN \('Normal', 'Street''Brawl'\)/);
  assert.match(result.sql, /"kills" BETWEEN 1 AND 10/);
  assert.match(result.sql, /"won" = TRUE/);
  assert.match(result.sql, /"start_time" >= TIMESTAMPTZ '2026-12-01'/);
  assert.match(result.sql, /"average_badge" IS NULL/);
  assert.match(result.sql, /contains\("name", 'x'''\)/);
  assert.match(result.sql, /"hero_id" NOT IN \(1, 2\)/);
  assert.match(result.sql, /avg\(len\("stats\.kills"\)\) AS "avg_len_stats_kills"/);
  assert.doesNotMatch(result.sql, /GROUP BY/);
});

test("rejects unknown columns, bad values and aggregates that do not fit", () => {
  const bad: Partial<QuerySpec>[] = [
    { groupBy: [{ column: "nope" }] },
    { filters: [{ column: "kills", op: "eq", values: ["1; DROP TABLE x"] }] },
    { filters: [{ column: "start_time", op: "gte", values: ["yesterday'--"] }] },
    { filters: [{ column: "start_time", op: "last_days", values: ["7 DAY; SELECT 1"] }] },
    { filters: [{ column: "won", op: "gt", values: ["1"] }] },
    { measures: [{ agg: "sum", column: "hero_id" }] },
    { measures: [{ agg: "avg", column: "game_mode" }] },
    { groupBy: [{ column: "stats.kills" }] },
    { measures: [] },
    { mode: "rows", columns: [] },
  ];
  for (const patch of bad) {
    const result = compileSpec(spec(patch), TABLE);
    assert.equal(result.ok, false, JSON.stringify(patch));
  }
});

test("rows mode lists columns with a limit", () => {
  const result = compileSpec(
    spec({ mode: "rows", columns: ["kills", "start_time"], filters: [], limit: 500_000 }),
    TABLE,
  );
  assert.ok(result.ok);
  assert.equal(result.sql, 'SELECT "kills", "start_time"\nFROM "match_player"\nLIMIT 100000');
});

test("parseSpec round-trips and rejects junk", () => {
  const s = spec({ groupBy: [{ column: "start_time", bucket: "day" }], orderBy: { key: "count", dir: "asc" } });
  assert.deepEqual(parseSpec(JSON.parse(JSON.stringify(s))), s);
  assert.equal(parseSpec({ table: "x" }), null);
  assert.equal(parseSpec({ ...s, filters: [{ column: "a", op: "drop", values: [] }] }), null);
  assert.equal(parseSpec({ ...s, measures: [{ agg: "count", column: 1 }] }), null);
});

test("explorerTables lists ready tables and their _latest views only", () => {
  const tables = explorerTables({
    tables: {
      match_player: { status: "ready", policy: "incremental", columns: [{ name: "start_time", type: "DateTime" }] },
      building: { status: "building", columns: [] },
      leaderboard: { status: "ready", policy: "snapshot", columns: [], files: [{ rows: 10 }] },
    },
    views: {
      match_player_latest: { columns: [{ name: "start_time", type: "TIMESTAMP WITH TIME ZONE" }] },
      "assets.heroes": { columns: [] },
    },
  });
  assert.deepEqual(
    tables.map((t) => [t.name, t.large, t.timeColumn ?? null, t.rows ?? null]),
    [
      ["leaderboard", false, null, 10],
      ["match_player", true, "start_time", null],
      ["match_player_latest", true, "start_time", null],
    ],
  );
});
