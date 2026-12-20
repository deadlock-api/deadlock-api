import assert from "node:assert/strict";
import { test } from "node:test";

import { type Manifest, type ManifestTable, lakeTables } from "./types";

function manifest(table: Partial<ManifestTable> = {}): Manifest {
  return {
    format_version: 1,
    version: 1,
    generated_at: null,
    public_url: "https://data.example.com/",
    format: "vortex",
    catalog: "v2/catalog/1.duckdb",
    duckdb_version: null,
    tables: {
      t: {
        policy: "snapshot",
        status: "ready",
        columns: [],
        files: [{ key: "v2/tables/t/a.vortex", kind: "snapshot", rows: 1, bytes: 1, built_at: "2026-12-06T00:00:00Z" }],
        sample: {
          key: "v2/tables/t/sample/s.parquet",
          rows: 1,
          bytes: 1,
          columns: 1,
          built_at: "2026-12-06T00:00:00Z",
        },
        ...table,
      },
    },
  };
}

test("previews read the sample of a table, never its Vortex files", () => {
  assert.deepEqual(lakeTables(manifest())[0]?.previewUrls, ["https://data.example.com/v2/tables/t/sample/s.parquet"]);
  assert.deepEqual(lakeTables(manifest({ sample: undefined }))[0]?.previewUrls, []);
});

test("a table that is still building is listed as building", () => {
  const tables = lakeTables(manifest({ policy: "incremental", status: "building", generation: 0, building: 1 }));
  assert.equal(tables.length, 1);
  assert.equal(tables[0]?.status, "building");
});
