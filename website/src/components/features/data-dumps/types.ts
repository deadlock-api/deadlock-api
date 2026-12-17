import type { LakeFormat } from "./utils";

export interface ColumnInfo {
  name: string;
  type: string;
  comment?: string;
}

// Shape of https://data.deadlock-api.com/v1/manifest.json and v2/manifest.json (written by the API's data_dump service).
export type FileKind = "base" | "delta" | "residual" | "snapshot";

export interface ManifestFile {
  key: string;
  kind: FileKind;
  generation?: number;
  partition?: number;
  lo?: number;
  hi?: number;
  rows: number;
  bytes: number;
  built_at: string;
  /** Base files: smallest/largest match_id and start_time (unix seconds) in the file. */
  min_match_id?: number;
  max_match_id?: number;
  min_start_time?: number;
  max_start_time?: number;
  /** The table's column count when the file was written: files with the same count share a schema. */
  columns?: number;
}

/** A small Parquet file of a Vortex table's first rows, for readers without a Vortex reader. */
export interface ManifestSample {
  key: string;
  rows: number;
  bytes: number;
  columns: number;
  built_at: string;
}

export interface ManifestTable {
  policy: "incremental" | "snapshot";
  status: "building" | "ready";
  columns: ColumnInfo[];
  watermark?: string;
  partition_expr?: string;
  generation?: number;
  building?: number;
  watermark_hi?: number;
  files: ManifestFile[];
  sample?: ManifestSample;
}

/** A view of the catalog: its SELECT reads the tables and views by their unqualified names. */
export interface ManifestView {
  sql: string;
  comment?: string;
  /** Columns with their DuckDB types. */
  columns: ColumnInfo[];
}

export interface Manifest {
  format_version: number;
  version: number;
  generated_at: string | null;
  public_url: string;
  /** Missing in manifests written before the Vortex lake: Parquet. */
  format?: LakeFormat;
  catalog: string | null;
  duckdb_version: string | null;
  tables: Record<string, ManifestTable>;
  /** Keyed by `<schema>.<name>`, or `<name>` in the default schema. */
  views?: Record<string, ManifestView>;
}

/** A view as shown on the page. `api` views read the live asset API, `lake` views the lake's own tables. */
export interface LakeView extends ManifestView {
  name: string;
  source: "api" | "lake";
}

export function lakeViews(manifest: Manifest): LakeView[] {
  return Object.entries(manifest.views ?? {})
    .map(([name, v]): LakeView => {
      const source: LakeView["source"] = /\bread_json\s*\(/i.test(v.sql) ? "api" : "lake";
      return Object.assign({}, v, { name, source });
    })
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** A table as shown on the page: the manifest entry plus the files readers should union. */
export interface LakeTable extends ManifestTable {
  name: string;
  /** Files of the current generation, each with its public URL. */
  files: (ManifestFile & { url: string })[];
  totalBytes: number;
  totalRows: number;
  lastBuiltAt: string | null;
  /** Parquet files the in-browser preview reads: the table's own files, or the sample of a Vortex table. */
  previewUrls: string[];
}

export function lakeFormat(manifest: Manifest): LakeFormat {
  return manifest.format ?? "parquet";
}

/** Whether a lake can stand in for the other one: it has a catalog and every table is loaded. */
export function isLakeComplete(manifest: Manifest): boolean {
  const tables = Object.values(manifest.tables);
  return manifest.catalog !== null && tables.length > 0 && tables.every((t) => t.status === "ready");
}

export function lakeTables(manifest: Manifest): LakeTable[] {
  const base = manifest.public_url.replace(/\/$/, "");
  return Object.entries(manifest.tables)
    .map(([name, t]) => {
      const generation = t.generation ?? 0;
      const files = t.files
        .filter((f) => t.policy === "snapshot" || (f.generation ?? 0) === generation)
        .map((f) => Object.assign({ url: `${base}/${f.key}` }, f))
        .sort((a, b) => a.key.localeCompare(b.key, undefined, { numeric: true }));
      const previewUrls =
        lakeFormat(manifest) === "parquet" ? files.map((f) => f.url) : t.sample ? [`${base}/${t.sample.key}`] : [];
      const table: LakeTable = Object.assign({}, t, {
        name,
        files,
        previewUrls,
        totalBytes: files.reduce((sum, f) => sum + f.bytes, 0),
        totalRows: files.reduce((sum, f) => sum + f.rows, 0),
        lastBuiltAt: files.reduce<string | null>(
          (latest, f) => (!latest || f.built_at > latest ? f.built_at : latest),
          null,
        ),
      });
      return table;
    })
    .sort((a, b) => a.name.localeCompare(b.name));
}
