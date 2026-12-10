// How a result value is printed: numbers grouped, shares as percents, times in UTC, ids by name where the game assets
// know them. Kept free of `~/` imports so plain Node tests can load it.

import type { ResultColumn } from "./profile";
import { parseTime, valueText } from "./profile";

/** Names for the values of id columns: hero 7 is "Wraith". */
export interface ValueNames {
  heroes: ReadonlyMap<number, string>;
  items: ReadonlyMap<number, string>;
}

export const NO_NAMES: ValueNames = { heroes: new Map(), items: new Map() };

/** Which names a column's values take, from the lake column it came from. */
export function nameKind(column: Pick<ResultColumn, "key" | "source">): keyof ValueNames | null {
  const name = (column.source ?? column.key).split(".").at(-1) ?? "";
  if (/(^|_)hero_id$/.test(name)) return "heroes";
  if (/(^|_)(item|upgrade)_id$/.test(name)) return "items";
  return null;
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const pad = (n: number) => String(n).padStart(2, "0");

/** An epoch-ms time in UTC: "Dec 9, 2026", with the time of day when it has one. */
export function formatTime(ms: number, withYear = true): string {
  const d = new Date(ms);
  const date = `${MONTHS[d.getUTCMonth()]} ${d.getUTCDate()}${withYear ? `, ${d.getUTCFullYear()}` : ""}`;
  const hasTime = d.getUTCHours() !== 0 || d.getUTCMinutes() !== 0 || d.getUTCSeconds() !== 0;
  return hasTime ? `${date} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}` : date;
}

const NUMBER = new Intl.NumberFormat("en-US", { maximumFractionDigits: 2 });
const COMPACT = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });

export function formatNumber(value: number, column?: Pick<ResultColumn, "format">): string {
  if (column?.format === "percent") return `${NUMBER.format(value * 100)}%`;
  return NUMBER.format(value);
}

/** A number on an axis tick: compact (12K) for large ones. */
export function formatTick(value: number, column?: Pick<ResultColumn, "format" | "type">): string {
  if (column?.type === "temporal") return formatTime(value, false);
  if (column?.format === "percent") return `${NUMBER.format(value * 100)}%`;
  return Math.abs(value) >= 10_000 ? COMPACT.format(value) : NUMBER.format(value);
}

/** One value of `column` as text; null and undefined are the caller's to show. */
export function formatValue(value: unknown, column: ResultColumn | undefined, names: ValueNames = NO_NAMES): string {
  if (value === null || value === undefined) return "";
  if (column) {
    const kind = nameKind(column);
    if (kind && (typeof value === "number" || typeof value === "string")) {
      const name = names[kind].get(Number(value));
      if (name) return name;
    }
    if (column.type === "temporal") {
      const ms = parseTime(value);
      if (ms !== null) return formatTime(ms);
    }
    if (typeof value === "number" && !column.identifier) return formatNumber(value, column);
  }
  return valueText(value);
}
