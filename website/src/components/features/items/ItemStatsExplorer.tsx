import { keepPreviousData, useQuery } from "@tanstack/react-query";
import type { AnalyticsApiItemStatsRequest, ItemStats } from "deadlock_api_client";
import { lazy, Suspense, useDeferredValue, useMemo } from "react";

import {
  type EnhancedColumnState,
  getDisplayItemStats,
  ItemStatsTable,
  useItemStatsRow,
  type WpaColumnState,
} from "~/components/features/items/ItemStatsTable";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import type { Dayjs } from "~/dayjs";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import type { GameMode, MatchMode } from "~/lib/game-mode";
import { itemWpaRequest, WPA_MAX_WINDOW_DAYS } from "~/lib/item-wpa";
import { itemUpgradesQueryOptions } from "~/queries/asset-queries";
import { shopableItemIds } from "~/queries/item-permutation-query";
import { itemStatsQueryOptions } from "~/queries/item-stats-query";
import { itemWpaStatsQueryOptions } from "~/queries/item-wpa-query";

// Recharts (~90 KB gzip) is only needed once a row is opened.
const ItemBuyTimingChart = lazy(() =>
  import("~/components/features/items/ItemBuyTimingChart").then((m) => ({ default: m.ItemBuyTimingChart })),
);

/** The details of an item row: when in a match the item is bought, and how that moves its win rate. */
function RowBuyTiming({ baseQueryOptions }: { baseQueryOptions: AnalyticsApiItemStatsRequest }) {
  const row = useItemStatsRow();
  return (
    <Suspense fallback={<LoadingState label="buy timing" size="sm" align="center" />}>
      <ItemBuyTimingChart itemIds={[row.itemId]} baseQueryOptions={baseQueryOptions} rowTotalMatches={row.matches} />
    </Suspense>
  );
}

export function ItemStatsExplorer({
  minRankId,
  maxRankId,
  minDate,
  maxDate,
  prevMinDate,
  prevMaxDate,
  sortBy,
  hero,
  minMatches,
  limit,
  minBoughtAtS,
  maxBoughtAtS,
  gameMode,
  matchMode,
  accountIds,
}: {
  minRankId?: number;
  maxRankId?: number;
  minDate?: Dayjs;
  maxDate?: Dayjs;
  prevMinDate?: Dayjs;
  prevMaxDate?: Dayjs;
  hero?: number | null;
  sortBy?: keyof ItemStats | "winrate";
  /** Rows with fewer matches are left out; the WPA column takes it as its minimum purchases. */
  minMatches?: number | null;
  limit?: number;
  minBoughtAtS?: number;
  maxBoughtAtS?: number;
  gameMode?: GameMode;
  matchMode?: MatchMode;
  /** Only these players' matches (the patron's own account filter). */
  accountIds?: number[];
}) {
  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(minDate, maxDate);
  const { minUnixTimestamp: prevMinTimestamp, maxUnixTimestamp: prevMaxTimestamp } = useNormalizedTimeRange(
    prevMinDate,
    prevMaxDate,
  );
  const hasPreviousInterval = prevMinDate != null && prevMaxDate != null;

  const { data: assetsItems, isLoading: isLoadingItemAssets } = useQuery(itemUpgradesQueryOptions);

  const queryStatOptions: AnalyticsApiItemStatsRequest = useMemo(
    () => ({
      minMatches,
      heroId: hero,
      minAverageBadge: minRankId,
      maxAverageBadge: maxRankId,
      minUnixTimestamp: minUnixTimestamp ?? 0,
      maxUnixTimestamp,
      minBoughtAtS,
      maxBoughtAtS,
      gameMode,
      matchMode,
      accountIds,
    }),
    [
      minMatches,
      hero,
      minRankId,
      maxRankId,
      minUnixTimestamp,
      maxUnixTimestamp,
      minBoughtAtS,
      maxBoughtAtS,
      gameMode,
      matchMode,
      accountIds,
    ],
  );

  const {
    data = [],
    isLoading: isLoadingItemStats,
    isPlaceholderData: isRefetchingItemStats,
  } = useQuery({
    ...itemStatsQueryOptions(queryStatOptions),
    placeholderData: keepPreviousData,
  });

  // The WPA column: the same filters, where WPA can answer them.
  const wpaRequest = useMemo(
    () =>
      itemWpaRequest({
        minUnixTimestamp: minUnixTimestamp ?? 0,
        maxUnixTimestamp,
        minAverageBadge: minRankId,
        maxAverageBadge: maxRankId,
        heroId: hero,
        minPurchases: minMatches,
        minBoughtAtS,
        maxBoughtAtS,
        gameMode,
        matchMode,
      }),
    [
      minUnixTimestamp,
      maxUnixTimestamp,
      minRankId,
      maxRankId,
      hero,
      minMatches,
      minBoughtAtS,
      maxBoughtAtS,
      gameMode,
      matchMode,
    ],
  );
  const wpaQuery = useQuery({
    ...itemWpaStatsQueryOptions(wpaRequest.status === "ready" ? wpaRequest.request : {}),
    enabled: wpaRequest.status === "ready",
    placeholderData: keepPreviousData,
  });
  const wpaState: WpaColumnState =
    wpaRequest.status === "unavailable"
      ? wpaRequest
      : wpaQuery.isError
        ? { status: "error" }
        : wpaQuery.data === undefined
          ? { status: "pending" }
          : { status: "ready", clamped: wpaRequest.clamped, days: WPA_MAX_WINDOW_DAYS };
  const wpaByItem = useMemo(
    () => new Map((wpaRequest.status === "ready" ? (wpaQuery.data ?? []) : []).map((row) => [row.item_id, row])),
    [wpaRequest.status, wpaQuery.data],
  );

  // Street Brawl drafts sometimes offer an item's enhanced version, under the same item id: its own column compares the
  // two. The main answer counts both, so the normal picks are the main answer less these. Asked for one hero only: the
  // API has no rollup for enhanced picks, and a season of every hero's (2026-12-10: over 20 s) times out, one hero's
  // takes half a second.
  const hasEnhancedItems = gameMode === "street_brawl" && hero != null;
  const enhancedQuery = useQuery({
    ...itemStatsQueryOptions({ ...queryStatOptions, enhancedItems: "only" }),
    enabled: hasEnhancedItems,
    placeholderData: keepPreviousData,
  });
  const enhancedState: EnhancedColumnState | undefined = !hasEnhancedItems
    ? undefined
    : enhancedQuery.isError
      ? "error"
      : enhancedQuery.data === undefined
        ? "pending"
        : "ready";
  const enhancedByItem = useMemo(
    () => new Map((hasEnhancedItems ? (enhancedQuery.data ?? []) : []).map((row) => [row.item_id, row])),
    [hasEnhancedItems, enhancedQuery.data],
  );

  const prevQueryStatOptions: AnalyticsApiItemStatsRequest = {
    ...queryStatOptions,
    minUnixTimestamp: prevMinTimestamp ?? 0,
    maxUnixTimestamp: prevMaxTimestamp,
  };

  const { data: prevData } = useQuery({
    ...itemStatsQueryOptions(prevQueryStatOptions),
    enabled: hasPreviousInterval,
    placeholderData: keepPreviousData,
  });

  const shopableIds = useMemo(() => shopableItemIds(assetsItems), [assetsItems]);
  const filteredData = useMemo(() => data.filter((item) => shopableIds.has(item.item_id)), [data, shopableIds]);
  // Scale the bars to the rows on screen: a hidden non-shop item with an extreme rate would squash every visible bar.
  const minWinRate = useMemo(() => Math.min(...filteredData.map((item) => item.wins / item.matches)), [filteredData]);
  const maxWinRate = useMemo(() => Math.max(...filteredData.map((item) => item.wins / item.matches)), [filteredData]);
  const minUsage = useMemo(() => Math.min(...filteredData.map((item) => item.matches)), [filteredData]);
  const maxUsage = useMemo(() => Math.max(...filteredData.map((item) => item.matches)), [filteredData]);
  const prevStatsMap = useMemo(() => {
    if (!prevData || !hasPreviousInterval) return undefined;
    const prevSumMatches = prevData.reduce((acc, row) => acc + row.matches, 0);
    // On the same base as this period's bars (shop items only), or the pick rate delta compares two scales.
    const prevMaxMatches = Math.max(
      ...prevData.filter((item) => shopableIds.has(item.item_id)).map((item) => item.matches),
    );
    const map = new Map<number, { winrate: number; pickrate: number; normalizedPickrate: number }>();
    for (const row of prevData) {
      map.set(row.item_id, {
        winrate: row.wins / row.matches,
        pickrate: row.matches / prevSumMatches,
        normalizedPickrate: row.matches / prevMaxMatches,
      });
    }
    return map;
  }, [prevData, hasPreviousInterval, shopableIds]);

  const sortedData = useMemo(
    () =>
      sortBy
        ? [...filteredData].sort((a, b) => {
            const a_score = sortBy !== "winrate" ? a[sortBy] : a.wins / a.matches;
            const b_score = sortBy !== "winrate" ? b[sortBy] : b.wins / b.matches;
            return (b_score || 0) - (a_score || 0);
          })
        : filteredData,
    [filteredData, sortBy],
  );

  const limitedData = useMemo(() => (limit ? sortedData.slice(0, limit) : sortedData), [sortedData, limit]);
  const displayData = useMemo(
    () => getDisplayItemStats(limitedData, assetsItems || [], wpaByItem, enhancedByItem),
    [limitedData, assetsItems, wpaByItem, enhancedByItem],
  );
  // Every row takes these options, so a filter change re-renders the whole table. Deferred, that render is
  // interruptible and stays out of the interaction that changed the filter.
  const rowQueryOptions = useDeferredValue(queryStatOptions);
  // One element for every row, so a re-render here leaves the memoized rows alone.
  const rowDetails = useMemo(() => <RowBuyTiming baseQueryOptions={rowQueryOptions} />, [rowQueryOptions]);

  if (isLoadingItemAssets) {
    return <LoadingState label="item stats" align="center" />;
  }

  return (
    <ItemStatsTable
      data={displayData}
      isLoading={isLoadingItemStats || isLoadingItemAssets}
      isRefetching={isRefetchingItemStats}
      minWinRate={minWinRate}
      maxWinRate={maxWinRate}
      minUsage={minUsage}
      maxUsage={maxUsage}
      trendParams={rowQueryOptions}
      prevStatsMap={prevStatsMap}
      wpaState={wpaState}
      enhancedState={enhancedState}
      details={rowDetails}
    />
  );
}
