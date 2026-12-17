import assert from "node:assert/strict";
import { test } from "node:test";

import { type Manifest, isLakeComplete, lakeTables } from "./types";

function manifest(format: Manifest["format"]): Manifest {
  return {
    format_version: 1,
    version: 1,
    generated_at: null,
    public_url: "https://data.example.com/",
    format,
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
      },
    },
  };
}

test("previews read the sample of a Vortex table and the files of a Parquet one", () => {
  assert.deepEqual(lakeTables(manifest("vortex"))[0]?.previewUrls, [
    "https://data.example.com/v2/tables/t/sample/s.parquet",
  ]);
  assert.deepEqual(lakeTables(manifest(undefined))[0]?.previewUrls, ["https://data.example.com/v2/tables/t/a.vortex"]);
});

test("a lake is complete with a catalog and every table ready", () => {
  const m = manifest("vortex");
  assert.equal(isLakeComplete(m), true);
  assert.equal(isLakeComplete({ ...m, catalog: null }), false);
  assert.equal(isLakeComplete({ ...m, tables: { t: { ...m.tables.t, status: "building" } } }), false);
  assert.equal(isLakeComplete({ ...m, tables: {} }), false);
});
