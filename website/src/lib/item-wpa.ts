import type { AnalyticsApiItemWpaStatsRequest } from "deadlock_api_client";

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
