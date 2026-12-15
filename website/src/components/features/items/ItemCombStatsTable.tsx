import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Fragment, memo } from "react";

import { ItemCell } from "~/components/domain/assets/ItemCell";
import { CHART_COLOR } from "~/components/patterns/charts/theme";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { ProgressBarWithLabel } from "~/components/ui/progress-bar";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "~/components/ui/table";
import { Tooltip, TooltipHeader, TooltipStat, TooltipStats, TooltipTarget } from "~/components/ui/tooltip";
import type { Dayjs } from "~/dayjs";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { fineShareDigits, formatFineShare, formatPercent } from "~/lib/format";
import type { GameMode, MatchMode } from "~/lib/game-mode";
import { itemUpgradesQueryOptions } from "~/queries/asset-queries";
import {
  itemPermutationStatsQueryOptions,
  listableItemCombos,
  rankItemCombos,
  shopableItemIds,
} from "~/queries/item-permutation-query";

import { useItemCombFilters } from "./useItemCombFilters";

const ComboItems = memo(function ComboItems({ itemIds }: { itemIds: number[] }) {
  return (
    <TableCell>
      {/* One item a line in a phone-sized table, so the win rate is the next column on screen. Wide, each item takes a
          slot of one fixed width (the longest names fit) and the plus one of its own, so the first, second and third
          items of every row stand in columns down the table. */}
      <div className="flex flex-col gap-1 @md:flex-row @md:items-center">
        {itemIds.map((itemId, i) => (
          <Fragment key={itemId}>
            {i > 0 && (
              <span aria-hidden="true" className="hidden w-6 shrink-0 text-center text-muted-foreground @md:inline">
                +
              </span>
            )}
            <ItemCell itemId={itemId} linkToDetail className="max-w-36 @md:w-52 @md:max-w-none @md:shrink-0" />
          </Fragment>
        ))}
      </div>
    </TableCell>
  );
});

const combKey = (itemIds: number[]) => [...itemIds].sort((a, b) => a - b).join("-");

/** Each combination's win rate and share of the matches of all the rows, by `combKey`. */
function prevShares(rows: { item_ids: number[]; wins: number; matches: number }[]) {
  const sumMatches = rows.reduce((acc, row) => acc + row.matches, 0);
  return new Map(
    rows.map((row) => [combKey(row.item_ids), { winrate: row.wins / row.matches, share: row.matches / sumMatches }]),
  );
}

export function ItemCombStatsTable({
  columns,
  limit,
  hideHeader,
  hideIndex,
  minRankId,
  maxRankId,
  minMatches,
  minDate,
  maxDate,
  prevMinDate,
  prevMaxDate,
  gameMode,
  matchMode,
  hero,
  accountIds,
}: {
  columns: string[];
  limit?: number;
  hideHeader?: boolean;
  hideIndex?: boolean;
  minRankId?: number;
  maxRankId?: number;
  minMatches?: number | null;
  minDate?: Dayjs;
  maxDate?: Dayjs;
  prevMinDate?: Dayjs;
  prevMaxDate?: Dayjs;
  gameMode?: GameMode;
  matchMode?: MatchMode;
  hero?: number | null;
  /** Only these players' matches (the patron's own account filter). */
  accountIds?: number[];
}) {
  const { combSize: combSizeFilter, combsToShow } = useItemCombFilters(limit);

  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(minDate, maxDate);
  const { minUnixTimestamp: prevMinTimestamp, maxUnixTimestamp: prevMaxTimestamp } = useNormalizedTimeRange(
    prevMinDate,
    prevMaxDate,
  );
  const hasPreviousInterval = prevMinDate != null && prevMaxDate != null;

  const { data: assetsItems } = useQuery(itemUpgradesQueryOptions);
  const shopableIds = shopableItemIds(assetsItems);

  const baseQuery = {
    combSize: combSizeFilter,
    heroId: hero,
    minMatches: minMatches ?? undefined,
    minAverageBadge: minRankId,
    maxAverageBadge: maxRankId,
    gameMode,
    matchMode,
    accountIds,
  };
  // A new combo size or filter keeps the last table on screen, washed out, until its answer lands: swapping it for a
  // spinner collapsed the page.
  const {
    data: itemCombData,
    isLoading,
    isPlaceholderData,
    isError,
    refetch,
  } = useQuery({
    ...itemPermutationStatsQueryOptions({ ...baseQuery, minUnixTimestamp: minUnixTimestamp ?? 0, maxUnixTimestamp }),
    placeholderData: keepPreviousData,
  });
  const { data: prevItemCombData } = useQuery({
    ...itemPermutationStatsQueryOptions({
      ...baseQuery,
      minUnixTimestamp: prevMinTimestamp ?? 0,
      maxUnixTimestamp: prevMaxTimestamp,
    }),
    enabled: hasPreviousInterval,
  });

  const filteredData = listableItemCombos(itemCombData ?? [], shopableIds);
  const limitedData = rankItemCombos(filteredData).slice(0, combsToShow);

  // A combination's share is its matches out of the matches of every listable combination, not only the rows shown,
  // so it keeps its meaning whatever "Show" is set to. Shares of item pairs are small (hundreds of items pair up), so
  // the bars run from zero to the largest share shown: a rare combination draws a short bar, not an empty one.
  const sumMatches = filteredData.reduce((acc, row) => acc + row.matches, 0);
  const maxShare = limitedData.reduce((max, row) => Math.max(max, row.matches / sumMatches), 0);
  const minWinrate = limitedData.reduce((min, row) => Math.min(min, row.wins / row.matches), 1);
  const maxWinrate = limitedData.reduce((max, row) => Math.max(max, row.wins / row.matches), 0);

  // The previous interval's shares are taken over its own listable combinations, the same basis as the current ones,
  // so intervals of different length compare fairly.
  const prevStatsMap = prevItemCombData && prevShares(listableItemCombos(prevItemCombData, shopableIds));

  return isLoading ? (
    <LoadingState label="item combinations" align="center" />
  ) : isError && !itemCombData ? (
    <ErrorState title="Item combinations did not load" onRetry={() => void refetch()} />
  ) : (
    <StaleOverlay active={isPlaceholderData} label="item combinations">
      <div className="@container">
        <Table aria-label="Item combinations">
          {!hideHeader && (
            <TableHeader tone="muted">
              <TableRow>
                {!hideIndex && <TableHead className="hidden text-center @md:table-cell">#</TableHead>}
                <TableHead>Item Combination</TableHead>
                {columns.includes("winRate") && <TableHead className="text-center">Win Rate</TableHead>}
                {columns.includes("pickRate") && <TableHead className="text-center">Share</TableHead>}
                {columns.includes("totalMatches") && <TableHead className="text-center">Total Matches</TableHead>}
              </TableRow>
            </TableHeader>
          )}
          <TableBody>
            {limitedData.map((row, index) => {
              const prev = prevStatsMap?.get(combKey(row.item_ids));
              const share = row.matches / sumMatches;
              return (
                <TableRow key={row.item_ids.join("-")}>
                  {!hideIndex && (
                    <TableCell className="hidden text-center font-semibold @md:table-cell">{index + 1}</TableCell>
                  )}
                  <ComboItems itemIds={row.item_ids} />
                  {columns.includes("winRate") && (
                    <TableCell className="text-center">
                      <Tooltip
                        content={
                          <>
                            <TooltipHeader title="Win rate" />
                            <TooltipStats>
                              <TooltipStat label="Matches" value={row.matches.toLocaleString("en-US")} />
                              <TooltipStat label="Wins" value={row.wins.toLocaleString("en-US")} />
                              <TooltipStat label="Win rate" value={`${((row.wins / row.matches) * 100).toFixed(2)}%`} />
                              {prev !== undefined && (
                                <TooltipStat label="Previous" value={`${(prev.winrate * 100).toFixed(2)}%`} />
                              )}
                            </TooltipStats>
                          </>
                        }
                      >
                        <TooltipTarget display="block">
                          <ProgressBarWithLabel
                            min={minWinrate}
                            max={maxWinrate}
                            value={row.wins / row.matches}
                            color={CHART_COLOR.primary}
                            label={`${formatPercent(row.wins / row.matches)} `}
                            delta={prev !== undefined ? row.wins / row.matches - prev.winrate : undefined}
                          />
                        </TooltipTarget>
                      </Tooltip>
                    </TableCell>
                  )}
                  {columns.includes("pickRate") && (
                    <TableCell className="text-center">
                      <Tooltip
                        content={
                          <>
                            <TooltipHeader title="Share of combo matches" />
                            <TooltipStats>
                              <TooltipStat
                                label="Matches"
                                value={`${row.matches.toLocaleString("en-US")} of ${sumMatches.toLocaleString("en-US")}`}
                              />
                              <TooltipStat label="Share" value={formatFineShare(share)} />
                              {prev !== undefined && (
                                <TooltipStat label="Previous" value={formatFineShare(prev.share)} />
                              )}
                            </TooltipStats>
                          </>
                        }
                      >
                        <TooltipTarget display="block">
                          <ProgressBarWithLabel
                            min={0}
                            max={maxShare}
                            value={share}
                            color={CHART_COLOR.pickRate}
                            label={formatFineShare(share)}
                            delta={prev !== undefined ? share - prev.share : undefined}
                            deltaDigits={fineShareDigits(share)}
                          />
                        </TooltipTarget>
                      </Tooltip>
                    </TableCell>
                  )}
                  {columns.includes("totalMatches") && (
                    <TableCell className="text-center">{row.matches.toLocaleString("en-US")}</TableCell>
                  )}
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </div>
    </StaleOverlay>
  );
}
