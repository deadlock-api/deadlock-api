import { useState } from "react";

import { HighlightedCode, type HighlightLanguage } from "~/components/patterns/code/HighlightedCode";
import { ResponsiveTab, ResponsiveTabsList } from "~/components/patterns/navigation/ResponsiveTabsList";
import { Card, CardContent } from "~/components/ui/card";
import { Tabs, TabsContent } from "~/components/ui/tabs";

import { McpInstructions } from "./McpSection";
import { CATALOG_URL, LAKE_URL, MANIFEST_URL } from "./utils";

const DUCKDB_EXAMPLE = `-- DuckDB 2.0+ (CLI or any client). The catalog is a plain read-only DuckDB file of views over Vortex files,
-- attached over HTTPS; no secrets, no S3 setup.
INSTALL vortex; LOAD vortex;
INSTALL httpfs; LOAD httpfs;
ATTACH '${CATALOG_URL}' AS lake (READ_ONLY);

SHOW ALL TABLES;
SELECT count(*) FROM lake.leaderboard;

-- match_player is exported incrementally: hourly delta files plus base files per partition.
-- Vortex keeps zone maps per column, so filters on match_id / account_id / start_time skip most of each file.
SELECT hero_id, count(*) AS games, avg(kills) AS kills
FROM lake.match_player
WHERE match_id BETWEEN 105000000 AND 105100000
GROUP BY ALL ORDER BY games DESC;

-- A row can appear twice (base + newer delta). match_player_latest keeps the newest per (match_id, account_id).
SELECT * FROM lake.match_player_latest WHERE match_id = 105000042;

-- lake.files lists every file with its bounds, to read only the files you need with read_vortex.
SELECT kind, count(*) AS files, sum(bytes) AS bytes FROM lake.files WHERE table_name = 'match_player' GROUP BY ALL;

-- lake.assets.* are views over the live asset API (heroes, items, ranks, ranked_seasons, accolades, ...),
-- read on every query, so ids resolve to names without a download step.
SELECT h.name AS hero, count(*) AS games
FROM lake.match_player AS p JOIN lake.assets.heroes AS h ON h.id = p.hero_id
WHERE p.match_id BETWEEN 105000000 AND 105100000
GROUP BY ALL ORDER BY games DESC;`;

const PYTHON_EXAMPLE = `# pip install duckdb pandas polars
import duckdb

con = duckdb.connect()
con.execute("INSTALL vortex; LOAD vortex; INSTALL httpfs; LOAD httpfs;")
con.execute("ATTACH '${CATALOG_URL}' AS lake (READ_ONLY)")

print(con.sql("SELECT count(*) FROM lake.leaderboard"))

query = """
    SELECT match_id, account_id, hero_id, kills, deaths, won
    FROM lake.match_player_latest
    WHERE match_id BETWEEN 136000000 AND 136009999
"""
df = con.sql(query).df()  # pandas
pl_df = con.sql(query).pl()  # polars
print(pl_df.group_by("hero_id").len().sort("len", descending=True))`;

const MANIFEST_EXAMPLE = `# ${MANIFEST_URL}
# Every table lists the vortex files readers should union (all URLs are plain HTTPS).
{
  "version": 123,
  "generated_at": "2026-09-17T14:03:00Z",
  "public_url": "${LAKE_URL}",
  "format": "vortex",
  "catalog": "v2/catalog/123.duckdb",
  "views": {
    "match_player_latest": { "sql": "SELECT * FROM match_player QUALIFY ...", "columns": [...] },
    "assets.heroes": { "sql": "SELECT * FROM read_json('https://api.deadlock-api.com/v1/assets/heroes', ...)", "columns": [...] }
  },
  "tables": {
    "leaderboard": {
      "policy": "snapshot", "status": "ready",
      "columns": [{ "name": "region", "type": "Enum8(...)" }, ...],
      "files": [{ "key": "v2/tables/leaderboard/snapshot/20260917T140000Z-ab12.vortex",
                  "kind": "snapshot", "rows": 14516322, "bytes": 12390978, "built_at": "..." }],
      "sample": { "key": "v2/tables/leaderboard/sample/20260917T140000Z-ab12.parquet", "rows": 100, ... }
    },
    "match_player": {
      "policy": "incremental", "status": "ready", "watermark": "created_at",
      "partition_expr": "intDiv(match_id, 1000000)", "generation": 1, "watermark_hi": 1789648080,
      "files": [
        { "key": "v2/tables/match_player/g1/base/part-105/....vortex", "kind": "base", "partition": 105, "hi": 1789640000,
          "min_match_id": 105000000, "max_match_id": 105041312, "min_start_time": 1786111200, "max_start_time": 1786190400, ... },
        { "key": "v2/tables/match_player/g1/delta/....vortex", "kind": "delta", "lo": 1789644480, "hi": 1789648080, ... }
      ]
    }
  }
}

# Files of the current generation only:  generation == table.generation  (snapshots: all files)
# Base files hold rows with watermark <= hi; deltas/residuals hold rows with watermark in (lo, hi].
# Base files carry min/max_match_id and min/max_start_time (unix seconds): pick files by range without opening them.
# "columns" is the table's column count when a file was written: read_vortex needs one count per file list,
# so read each count's files with its own read_vortex and combine them with UNION ALL BY NAME.
# Enums are strings, timestamps are microseconds in UTC, and maps are lists of {key, value} structs.
# "sample" is a Parquet file of the first rows, for tools without a Vortex reader.
# A table whose "status" is "building" has no complete generation yet; the catalog leaves it out until it is ready.
# Files are immutable and uniquely named; the manifest is the only object that changes.
# Views: create the tables first, then each view as CREATE VIEW <name> AS <sql> (assets.* read the asset API live).`;

const CURL_EXAMPLE = `# List the tables and their files
curl -s ${MANIFEST_URL} | jq '.tables | map_values({policy, status, files: (.files | length)})'

# Download every file of one table (all URLs are public HTTPS, no signing)
curl -s ${MANIFEST_URL} \\
  | jq -r --arg t leaderboard '.public_url as $b | .tables[$t].files[] | "\\($b)/\\(.key)"' \\
  | xargs -n1 curl -sO

# The catalog is a plain DuckDB file too
curl -sO ${CATALOG_URL}`;

interface UsageTab {
  id: string;
  label: string;
  language: HighlightLanguage;
  code: string;
}

const MCP_TAB: UsageTab = { id: "mcp", label: "MCP Server (AI assistants)", language: "bash", code: "" };

const TABS: UsageTab[] = [
  MCP_TAB,
  { id: "duckdb", label: "DuckDB", language: "sql", code: DUCKDB_EXAMPLE },
  { id: "python", label: "Python / Polars", language: "python", code: PYTHON_EXAMPLE },
  { id: "manifest", label: "Manifest", language: "json", code: MANIFEST_EXAMPLE },
  { id: "curl", label: "curl", language: "bash", code: CURL_EXAMPLE },
];

/** How to read the lake: the MCP server, DuckDB, Python, the manifest and plain downloads. */
export function UsageInstructions() {
  const [tab, setTab] = useState<string>(MCP_TAB.id);
  return (
    <Card tone="glass" size="sm" radius="lg">
      <CardContent>
        <Tabs value={tab} onValueChange={setTab} className="gap-4">
          <ResponsiveTabsList variant="line" aria-label="Usage guides">
            {TABS.map((t) => (
              <ResponsiveTab key={t.id} value={t.id}>
                {t.label}
              </ResponsiveTab>
            ))}
          </ResponsiveTabsList>
          {TABS.map((t) => (
            <TabsContent key={t.id} value={t.id}>
              {t.id === "mcp" ? (
                <McpInstructions />
              ) : (
                <HighlightedCode code={t.code} language={t.language} actions="copy" />
              )}
            </TabsContent>
          ))}
        </Tabs>
      </CardContent>
    </Card>
  );
}
