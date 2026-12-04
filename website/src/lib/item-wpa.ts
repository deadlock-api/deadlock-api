import type { AnalyticsApiItemWpaStatsRequest, ItemWpaStats, WpaGrade } from "deadlock_api_client";

import type { GameMode, MatchMode } from "~/lib/game-mode";
import { MAX_BADGE } from "~/lib/rank-utils";

/** The longest window the WPA endpoint answers, in whole UTC days (first and last included). */
export const WPA_MAX_WINDOW_DAYS = 62;
const DAY_S = 86_400;

/** The item table's filters, as the WPA request is derived from them. */
export interface ItemWpaFilters {
  minUnixTimestamp?: number;
  maxUnixTimestamp?: number;
  minAverageBadge?: number;
  maxAverageBadge?: number;
  heroId?: number | null;
  /** Enemy heroes and included or left-out items narrow the matches, which WPA cannot. */
  enemyCount: number;
  itemFilterCount: number;
  minBoughtAtS?: number;
  maxBoughtAtS?: number;
  gameMode?: GameMode;
  matchMode?: MatchMode;
}

/**
 * The WPA request that answers the item table's filters, or why none can. A window longer than the endpoint's is cut to
 * its last days (`clamped`): the age decay weighs the older days little anyway. Its first day starts at a UTC midnight,
 * so the request, and its cache entry, stay the same all day.
 */
export type ItemWpaRequest =
  | { status: "ready"; request: AnalyticsApiItemWpaStatsRequest; clamped: boolean }
  | { status: "unavailable"; reason: string };

export function itemWpaRequest(filters: ItemWpaFilters, nowS: number = Date.now() / 1000): ItemWpaRequest {
  if (filters.gameMode === "street_brawl") return { status: "unavailable", reason: "WPA covers Normal matches only." };
  if (filters.matchMode === "unranked") {
    return { status: "unavailable", reason: "WPA is not measured for unranked matches alone." };
  }
  if (filters.enemyCount > 0) return { status: "unavailable", reason: "WPA cannot be filtered by enemy heroes." };
  if (filters.itemFilterCount > 0) {
    return { status: "unavailable", reason: "WPA cannot be filtered by included or excluded items." };
  }

  const lastDayStart = Math.floor((filters.maxUnixTimestamp ?? nowS) / DAY_S) * DAY_S;
  const earliest = lastDayStart - (WPA_MAX_WINDOW_DAYS - 1) * DAY_S;
  const requestedMin = filters.minUnixTimestamp ?? 0;
  const clamped = requestedMin < earliest;
  // Ranked only: any badge bound leaves out the unranked matches, which have no badge.
  const ranked = filters.matchMode === "ranked";
  return {
    status: "ready",
    clamped,
    request: {
      minUnixTimestamp: clamped ? earliest : requestedMin,
      maxUnixTimestamp: filters.maxUnixTimestamp,
      minAverageBadge: ranked ? (filters.minAverageBadge ?? 0) : filters.minAverageBadge,
      maxAverageBadge: ranked ? (filters.maxAverageBadge ?? MAX_BADGE) : filters.maxAverageBadge,
      heroIds: filters.heroId != null ? String(filters.heroId) : undefined,
      minBoughtAtS: filters.minBoughtAtS,
      maxBoughtAtS: filters.maxBoughtAtS,
    },
  };
}

/** A WPA grade in words: how clearly the item helps or hurts. */
export const WPA_GRADE_NAMES: Record<WpaGrade, string> = {
  clearly_better: "Clearly helps",
  better: "Likely helps",
  unclear: "Unclear",
  worse: "Likely hurts",
  clearly_worse: "Clearly hurts",
};

/** Percentage points with a sign: "+1.5 pp", "\u22120.4 pp". */
export function formatPp(value: number): string {
  return `${value > 0 ? "+" : value < 0 ? "\u2212" : ""}${Math.abs(value).toFixed(1)} pp`;
}

/** Whether the WPA's interval leaves out zero. */
export function wpaSignificant(wpa: ItemWpaStats): boolean {
  return wpa.grade !== "unclear";
}

/**
 * The bar scale for a set of WPA intervals, in whole pp: the 95th percentile of their ends, so a few rare items with very
 * wide intervals run off the edge instead of flattening every other band.
 */
export function wpaBarScale(rows: Iterable<ItemWpaStats | undefined>): number {
  const ends = [...rows]
    .flatMap((wpa) => (wpa ? [Math.abs(wpa.wpa_low), Math.abs(wpa.wpa_high)] : []))
    .sort((a, b) => a - b);
  if (ends.length === 0) return 1;
  return Math.max(1, Math.ceil(ends[Math.min(ends.length - 1, Math.floor(ends.length * 0.95))]));
}
