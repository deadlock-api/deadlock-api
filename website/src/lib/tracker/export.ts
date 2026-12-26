import type { PlayerMatchHistoryEntry } from "deadlock_api_client";

import { perHeroRows, summarize, type TrackerFilterValues } from "./compute";

/** What the tracker's JSON download holds: the filters, the totals and heroes they give, and every match behind them. */
export function trackerExport(
  accountId: number,
  filters: TrackerFilterValues,
  entries: readonly PlayerMatchHistoryEntry[],
) {
  const matches = [...entries].sort((a, b) => b.start_time - a.start_time || b.match_id - a.match_id);
  return {
    account_id: accountId,
    filters: {
      mode: filters.mode,
      hero_id: filters.heroId,
      result: filters.result,
      min_unix_timestamp: filters.minUnixTimestamp ?? null,
      max_unix_timestamp: filters.maxUnixTimestamp ?? null,
    },
    summary: summarize(matches),
    heroes: perHeroRows(matches),
    matches,
  };
}
