// What each column of a query result holds: its type, known from the builder or inferred from the JSON values of a
// hand-written query, plus the counts a chart choice depends on (distinct values, nulls, range).

import type { KnownColumn } from "./compile";
import { isIdentifierName, type LogicalType } from "./schema";

export interface ResultColumn extends KnownColumn {
  distinct: number;
  nulls: number;
  /** Numbers and times (as epoch ms): the smallest and largest value. */
  min?: number;
  max?: number;
  /** The longest text of a value, for laying out category labels. */
  maxLabelLength: number;
}

export type ResultRow = Record<string, unknown>;

const TIME_TEXT = /^\d{4}-\d{2}-\d{2}([ T]\d{2}:\d{2}(:\d{2}(\.\d+)?)?)?\s*(Z|[+-]\d{2}(:?\d{2})?)?$/;

/** A value as text: JSON for lists and maps, empty for null. */
export function valueText(value: unknown): string {
  switch (typeof value) {
    case "string":
      return value;
    case "number":
    case "bigint":
    case "boolean":
      return value.toString();
    case "undefined":
      return "";
    default:
      return value === null ? "" : (JSON.stringify(value) ?? "");
  }
}

/** A timestamp as DuckDB writes it to JSON ("2026-12-01 00:00:00+00", "2026-12-01T00:00:00Z") in epoch ms. */
export function parseTime(value: unknown): number | null {
  if (typeof value !== "string" || !TIME_TEXT.test(value.trim())) return null;
  let text = value.trim().replace(" ", "T").replace(/\s+/, "");
  // A date alone, or a time without a zone, is UTC: the lake stores UTC.
  if (/^\d{4}-\d{2}-\d{2}$/.test(text)) text += "T00:00:00Z";
  else {
    // "+00" → "+00:00", which Date.parse needs.
    text = text.replace(/(T[\d:.]+[+-]\d{2})$/, "$1:00").replace(/(T[\d:.]+[+-]\d{2})(\d{2})$/, "$1:$2");
    if (!/(Z|[+-]\d{2}:\d{2})$/.test(text)) text += "Z";
  }
  const ms = Date.parse(text);
  return Number.isNaN(ms) ? null : ms;
}

function inferType(values: unknown[]): LogicalType {
  const present = values.filter((v) => v !== null && v !== undefined);
  if (present.length === 0) return "categorical";
  if (present.every((v) => typeof v === "number" || typeof v === "bigint")) return "quantitative";
  if (present.every((v) => typeof v === "boolean")) return "boolean";
  if (present.some((v) => typeof v === "object")) return "nested";
  if (present.every((v) => parseTime(v) !== null)) return "temporal";
  // Numbers too large for a double arrive as strings: still numbers.
  if (present.every((v) => typeof v === "string" && /^-?\d+(\.\d+)?$/.test(v))) return "quantitative";
  return "categorical";
}

/** `value` as a number on its column's axis: epoch ms for times. */
export function numericValue(value: unknown, type: LogicalType): number | null {
  if (value === null || value === undefined) return null;
  if (type === "temporal") return parseTime(value);
  if (typeof value === "number") return Number.isFinite(value) ? value : null;
  if (typeof value === "bigint") return Number(value);
  if (typeof value === "string" && value.trim() !== "") {
    const n = Number(value);
    return Number.isFinite(n) ? n : null;
  }
  return null;
}

/** The column names of a result: the known ones, else the keys of the first row, in order. */
export function resultKeys(rows: readonly ResultRow[], known?: readonly KnownColumn[]): string[] {
  if (known && known.length > 0) return known.map((c) => c.key);
  return rows.length > 0 ? Object.keys(rows[0]) : [];
}

/** Profiles every column of `rows`. Columns in `known` keep their declared type and role. */
export function profileColumns(rows: readonly ResultRow[], known?: readonly KnownColumn[]): ResultColumn[] {
  return resultKeys(rows, known).map((key) => {
    const values = rows.map((row) => row[key]);
    const declared = known?.find((c) => c.key === key);
    let base: KnownColumn;
    if (declared) base = declared;
    else {
      const inferred = inferType(values);
      const identifier = inferred === "quantitative" && isIdentifierName(key);
      const type: LogicalType = identifier ? "categorical" : inferred;
      base = {
        key,
        label: key,
        type,
        role: type === "quantitative" ? "measure" : "dimension",
        identifier,
        source: key,
      };
    }
    const seen = new Set<string>();
    let nulls = 0;
    let min = Infinity;
    let max = -Infinity;
    let maxLabelLength = 0;
    for (const value of values) {
      if (value === null || value === undefined) {
        nulls += 1;
        continue;
      }
      const text = valueText(value);
      seen.add(text);
      maxLabelLength = Math.max(maxLabelLength, text.length);
      if (base.type === "quantitative" || base.type === "temporal") {
        const n = numericValue(value, base.type);
        if (n !== null) {
          min = Math.min(min, n);
          max = Math.max(max, n);
        }
      }
    }
    return {
      ...base,
      distinct: seen.size,
      nulls,
      ...(min <= max ? { min, max } : {}),
      maxLabelLength,
    };
  });
}
