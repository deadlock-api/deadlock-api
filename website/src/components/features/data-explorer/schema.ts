// The data lake's tables as the explorer sees them: each column's logical type (what a chart can do with it), how a
// literal of it is written in SQL, and whether it identifies something rather than measures it. Pure, so it is tested
// without a DOM. Kept free of `~/` imports so plain Node tests can load it.

/** What a chart can do with a column. */
export type LogicalType = "quantitative" | "temporal" | "categorical" | "boolean" | "nested";

/** How a literal compared with the column is written: `42`, `'Ranked'`, `TRUE`, `TIMESTAMPTZ '…'`. */
export type Storage = "number" | "string" | "boolean" | "time" | "list" | "other";

export interface ExplorerColumn {
  name: string;
  /** The type as the manifest lists it: ClickHouse's for tables, DuckDB's for views. */
  sourceType: string;
  type: LogicalType;
  storage: Storage;
  /** An id (hero, match, account) or a code (slot, lane): grouped and counted, never summed or averaged. */
  identifier: boolean;
  /** An enum's values, offered as the choices of a filter. */
  enumValues?: string[];
  comment?: string;
}

export interface ExplorerTable {
  name: string;
  columns: ExplorerColumn[];
  comment?: string;
  /** The column a time window filters on (`start_time`), when the table has one. */
  timeColumn?: string;
  /** Rows across the table's files, when the manifest lists them. */
  rows?: number;
  /** Scans of this table are expensive enough to need a time window: `match_player` is about a terabyte. */
  large: boolean;
}

/** The manifest fields the explorer reads (a subset of `features/data-dumps/types.ts#Manifest`). */
export interface ManifestLike {
  tables: Record<
    string,
    {
      status: string;
      policy?: string;
      columns: { name: string; type: string; comment?: string }[];
      files?: { rows: number; generation?: number }[];
      generation?: number;
    }
  >;
  views?: Record<string, { comment?: string; columns: { name: string; type: string; comment?: string }[] }>;
}

const IDENTIFIER_NAMES = new Set(["player_slot", "assigned_lane", "party", "team", "player_team", "lane"]);

/** Whether a column named `name` holds ids or codes rather than amounts. */
export function isIdentifierName(name: string): boolean {
  const base = name.split(".").at(-1) ?? name;
  return IDENTIFIER_NAMES.has(base) || /(^|_)id$/.test(base) || /_steam_id|steamid/.test(base);
}

/** `Nullable(T)`, `LowCardinality(T)` unwrapped to `T`. */
function unwrap(type: string): string {
  const match = /^(?:Nullable|LowCardinality)\((.*)\)$/.exec(type.trim());
  return match ? unwrap(match[1]) : type.trim();
}

/** The values of a ClickHouse `Enum8('A' = 0, 'B' = 1)`. */
function enumValues(type: string): string[] {
  return [...type.matchAll(/'((?:[^'\\]|\\.)*)'\s*=/g)].map((m) => m[1].replace(/\\(.)/g, "$1"));
}

/** A column type, ClickHouse's or DuckDB's, as the explorer handles it. */
export function classifyType(sourceType: string): {
  type: LogicalType;
  storage: Storage;
  enumValues?: string[];
} {
  const type = unwrap(sourceType);
  const upper = type.toUpperCase();
  if (/^ENUM(8|16)?\(/.test(upper)) return { type: "categorical", storage: "string", enumValues: enumValues(type) };
  if (/^ARRAY\(|\[\]$/.test(upper) || upper.startsWith("LIST")) return { type: "nested", storage: "list" };
  if (/^(MAP|TUPLE|STRUCT|NESTED|JSON|OBJECT|VARIANT)\b/.test(upper)) return { type: "nested", storage: "other" };
  if (/^(BOOL|BOOLEAN)$/.test(upper)) return { type: "boolean", storage: "boolean" };
  if (/^(DATETIME|DATE|TIMESTAMP)/.test(upper)) return { type: "temporal", storage: "time" };
  if (
    /^(U?INT\d*|U?(TINY|SMALL|BIG|HUGE)INT|INTEGER|UINTEGER|FLOAT\d*|DOUBLE|REAL|DECIMAL|NUMERIC)\b/.test(upper) ||
    upper.startsWith("DECIMAL")
  )
    return { type: "quantitative", storage: "number" };
  if (/^(STRING|VARCHAR|TEXT|FIXEDSTRING|UUID|IPV[46])\b/.test(upper))
    return { type: "categorical", storage: "string" };
  return { type: "categorical", storage: "other" };
}

export function toExplorerColumn(column: { name: string; type: string; comment?: string }): ExplorerColumn {
  const { type, storage, enumValues: values } = classifyType(column.type);
  const identifier = type === "quantitative" && isIdentifierName(column.name);
  return {
    name: column.name,
    sourceType: column.type,
    // An id is a category: hero 7 is not more than hero 6.
    type: identifier ? "categorical" : type,
    storage,
    identifier,
    ...(values && values.length > 0 ? { enumValues: values } : {}),
    // The manifest's comments on views start with the ClickHouse type, which the type column already shows.
    ...(column.comment ? { comment: column.comment } : {}),
  };
}

const TIME_COLUMNS = ["start_time", "created_at", "updated_at", "timestamp", "time"];

/** Tables over this many rows get a time window by default. */
const LARGE_ROWS = 50_000_000;

/**
 * What `/v1/sql` can query: every ready table of the manifest, plus each table's `_latest` view over it. The asset
 * views (`assets.*`) read the live API and are not reachable from it.
 */
export function explorerTables(manifest: ManifestLike): ExplorerTable[] {
  const tables: ExplorerTable[] = [];
  for (const [name, table] of Object.entries(manifest.tables)) {
    if (table.status !== "ready") continue;
    const columns = table.columns.map(toExplorerColumn);
    const generation = table.generation ?? 0;
    const files = (table.files ?? []).filter((f) => table.policy === "snapshot" || (f.generation ?? 0) === generation);
    const rows = files.length > 0 ? files.reduce((sum, f) => sum + f.rows, 0) : undefined;
    const timeColumn = TIME_COLUMNS.find((t) => columns.some((c) => c.name === t && c.type === "temporal"));
    tables.push({
      name,
      columns,
      ...(timeColumn ? { timeColumn } : {}),
      ...(rows !== undefined ? { rows } : {}),
      large: table.policy === "incremental" || (rows ?? 0) > LARGE_ROWS,
    });
  }
  const ready = new Set(tables.map((t) => t.name));
  for (const [name, view] of Object.entries(manifest.views ?? {})) {
    const base = name.endsWith("_latest") ? name.slice(0, -"_latest".length) : null;
    if (!base || !ready.has(base)) continue;
    const columns = view.columns.map(toExplorerColumn);
    const timeColumn = TIME_COLUMNS.find((t) => columns.some((c) => c.name === t && c.type === "temporal"));
    tables.push({
      name,
      columns,
      ...(view.comment ? { comment: view.comment } : {}),
      ...(timeColumn ? { timeColumn } : {}),
      large: true,
    });
  }
  return tables.sort((a, b) => a.name.localeCompare(b.name));
}
