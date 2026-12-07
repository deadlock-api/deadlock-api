import type { AnalyticsApiItemWpaStatsRequest, ItemWpaStats, WpaGrade } from "deadlock_api_client";

import { type GameMode, type MatchMode, type Mode, MODE_CONFIG, MODES } from "~/lib/game-mode";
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
  /** Rows with fewer purchases are left out (the endpoint's default is 20). */
  minPurchases?: number | null;
  minBoughtAtS?: number;
  maxBoughtAtS?: number;
  /** Any mode but Normal is unavailable, the item stats request's wider set included. */
  gameMode?: GameMode | (string & {}) | null;
  matchMode?: MatchMode | (string & {}) | null;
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
  if (filters.gameMode != null && filters.gameMode !== "normal") {
    return { status: "unavailable", reason: "WPA covers Normal matches only." };
  }
  if (filters.matchMode === "unranked") {
    return { status: "unavailable", reason: "WPA is not measured for unranked matches alone." };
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
      minPurchases: filters.minPurchases ?? undefined,
    },
  };
}

/** The modes WPA answers: Normal matches, ranked alone or with unranked (as `itemWpaRequest` reads them). */
export const WPA_MODES: readonly Mode[] = MODES.filter(
  (mode) => MODE_CONFIG[mode].gameMode === "normal" && MODE_CONFIG[mode].matchMode !== "unranked",
);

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

/** WPA steps whose range reaches further than this either side of the value are left out of the timing chart. */
export const WPA_TIMING_MAX_HALF_RANGE_PP = 5;
/** The width of the endpoint's `game_time_min` buckets, in minutes. */
const WPA_TIMING_STEP_MIN = 10;

export interface WpaTimingPoint {
  /** The middle of the step, in game minutes: where the point sits on the axis. */
  minute: number;
  start: number;
  end: number;
  wpa: number;
  /** `[wpa_low, wpa_high]`, for a range `Area`. */
  range: [number, number];
  row: ItemWpaStats;
}

/**
 * Each item's WPA by purchase time (`bucket=game_time_min` rows), in game order. A step whose range is wider than
 * ±`WPA_TIMING_MAX_HALF_RANGE_PP` says almost nothing and would stretch the axis for every other step, so it is left out.
 */
export function wpaTimingSeries(
  rows: readonly ItemWpaStats[],
  itemIds: readonly number[],
): Map<number, WpaTimingPoint[]> {
  const series = new Map<number, WpaTimingPoint[]>(itemIds.map((id) => [id, []]));
  for (const row of rows) {
    const points = series.get(row.item_id);
    if (!points || (row.wpa_high - row.wpa_low) / 2 > WPA_TIMING_MAX_HALF_RANGE_PP) continue;
    points.push({
      minute: row.bucket + WPA_TIMING_STEP_MIN / 2,
      start: row.bucket,
      end: row.bucket + WPA_TIMING_STEP_MIN,
      wpa: row.wpa,
      range: [row.wpa_low, row.wpa_high],
      row,
    });
  }
  for (const points of series.values()) points.sort((a, b) => a.start - b.start);
  return series;
}

/** A WPA axis centred on zero that holds every point's range, on steps of 1, 2, 5, 10 or 20 pp. */
export function wpaTimingAxis(points: Iterable<WpaTimingPoint>): { domain: [number, number]; ticks: number[] } {
  let reach = 1;
  for (const point of points) reach = Math.max(reach, Math.abs(point.range[0]), Math.abs(point.range[1]));
  const step = [1, 2, 5, 10].find((s) => reach / s <= 4) ?? 20;
  const top = Math.ceil(reach / step) * step;
  const ticks = Array.from({ length: (2 * top) / step + 1 }, (_, i) => i * step - top);
  return { domain: [-top, top], ticks };
}

/** The game-minute axis of the timing chart: from the first step's start to the last one's end, a tick every step. */
export function wpaTimingMinutes(points: Iterable<WpaTimingPoint>): { domain: [number, number]; ticks: number[] } {
  let lo = Infinity;
  let hi = -Infinity;
  for (const point of points) {
    lo = Math.min(lo, point.start);
    hi = Math.max(hi, point.end);
  }
  if (!Number.isFinite(lo)) return { domain: [0, WPA_TIMING_STEP_MIN], ticks: [0, WPA_TIMING_STEP_MIN] };
  const ticks = Array.from({ length: (hi - lo) / WPA_TIMING_STEP_MIN + 1 }, (_, i) => lo + i * WPA_TIMING_STEP_MIN);
  return { domain: [lo, hi], ticks };
}
