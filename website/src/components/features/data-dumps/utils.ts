import { day } from "~/dayjs";
import { type CellType, formatDuckDbValue } from "~/lib/duckdb-format";
import { formatUtcDateTime } from "~/lib/format";

export const LAKE_URL = "https://data.deadlock-api.com";

/** The file format of a lake: Parquet with a DuckLake catalog (v1), or Vortex with a plain DuckDB catalog (v2). */
export type LakeFormat = "parquet" | "vortex";

export const LAKES: Record<LakeFormat, { manifestUrl: string; catalogUrl: string }> = {
  parquet: { manifestUrl: `${LAKE_URL}/v1/manifest.json`, catalogUrl: `${LAKE_URL}/v1/catalog.ducklake` },
  vortex: { manifestUrl: `${LAKE_URL}/v2/manifest.json`, catalogUrl: `${LAKE_URL}/v2/catalog.duckdb` },
};

/** The lake the page describes before its manifest has loaded. Switch to "vortex" once v2 has replaced v1. */
export const DEFAULT_LAKE_FORMAT: LakeFormat = "parquet";

export const MANIFEST_URL = LAKES[DEFAULT_LAKE_FORMAT].manifestUrl;
export const CATALOG_URL = LAKES[DEFAULT_LAKE_FORMAT].catalogUrl;

/** A manifest timestamp (UTC, with or without its zone) in UTC: the same text on the server and in the browser. */
export function formatTimestamp(s: string | null | undefined): string {
  return s ? formatUtcDateTime(day.utc(s).toDate()) : "—";
}

export function formatUnix(seconds: number | null | undefined): string {
  return seconds ? formatUtcDateTime(new Date(seconds * 1000)) : "—";
}

export function formatBytes(n: number): string {
  if (n === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let val = n;
  while (val >= 1024 && i < units.length - 1) {
    val /= 1024;
    i++;
  }
  const decimals = i === 0 ? 0 : val >= 100 ? 0 : val >= 10 ? 1 : 2;
  return `${val.toFixed(decimals)} ${units[i]}`;
}

export function formatRows(n: number): string {
  return new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 }).format(n);
}

/** A cell of a DuckDB result, printed by its column's type: the grid and the CSV share it. */
export function formatCell(v: unknown, cell?: CellType, nullDisplay = "—"): string {
  return formatDuckDbValue(v, cell, nullDisplay);
}

function escapeCsvField(s: string): string {
  if (/[",\n\r]/.test(s)) return `"${s.replace(/"/g, '""')}"`;
  return s;
}

export function toCsv(columns: { name: string; cell?: CellType }[], rows: unknown[][]): string {
  const header = columns.map((c) => escapeCsvField(c.name)).join(",");
  const body = rows
    .map((r) => r.map((c, j) => escapeCsvField(formatCell(c, columns[j]?.cell, ""))).join(","))
    .join("\n");
  return body ? `${header}\n${body}` : header;
}

export function deriveCsvFilename(urls: string[], fallback = "preview"): string {
  if (urls.length === 0) return `${fallback}.csv`;
  const first = urls[0].split("/").pop() ?? `${fallback}.parquet`;
  const base = first.replace(/\.(parquet|vortex)$/i, "");
  if (urls.length > 1) return `${base.replace(/_\d+$/, "")}.csv`;
  return `${base}.csv`;
}
