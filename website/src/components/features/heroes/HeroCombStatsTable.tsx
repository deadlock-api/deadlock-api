import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { parseAsStringLiteral, useQueryState } from "nuqs";

import { HeroCell } from "~/components/domain/assets/HeroCell";
import { CHART_COLOR } from "~/components/patterns/charts/theme";
import { SortableHeader } from "~/components/patterns/data-table/SortableHeader";
import { TableEmptyRow } from "~/components/patterns/data-table/TableEmptyRow";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { sortParams, useSort } from "~/components/ui/hooks/use-sort";
import { ProgressBarWithLabel } from "~/components/ui/progress-bar";
import { Inline } from "~/components/ui/stack";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "~/components/ui/table";
import { Tooltip, TooltipStat, TooltipStats, TooltipTarget } from "~/components/ui/tooltip";
import type { Dayjs } from "~/dayjs";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { fineShareDigits, formatFineShare, formatPercent } from "~/lib/format";
import type { GameMode, MatchMode } from "~/lib/game-mode";
import { shrunkWinRate } from "~/lib/shrinkage";
import { heroCombStatsQueryOptions } from "~/queries/hero-comb-stats-query";

import { useHeroCombFilters } from "./useHeroCombFilters";

const SORT_KEYS = ["winRate", "share", "matches"] as const;
type SortKey = (typeof SORT_KEYS)[number];
const parseAsSortKey = parseAsStringLiteral(SORT_KEYS);
const parseAsSortDir = parseAsStringLiteral(["desc", "asc"] as const);

const combKey = (heroIds: number[]) => [...heroIds].sort((a, b) => a - b).join("-");

/** Each combination's win rate and share of the matches of all the rows, by `combKey`. */
function prevShares(rows: { hero_ids: number[]; wins: number; matches: number }[]) {
  const sumMatches = rows.reduce((acc, row) => acc + row.matches, 0);
  return new Map(
    rows.map((row) => [combKey(row.hero_ids), { winrate: row.wins / row.matches, share: row.matches / sumMatches }]),
  );
}

/**
 * The combinations the table can list for these filters. The API filters whole teams, so a combination may still be
 * missing an included hero, or repeat one.
 */
function listableCombs<Row extends { hero_ids: number[] }>(
  rows: Row[] | undefined,
  combSize: number,
  includeHeroIds: number[],
  excludeHeroIds: number[],
) {
  return (rows || [])
    .filter((row) => new Set(row.hero_ids).size === combSize)
    .filter((row) => includeHeroIds.every((heroId) => row.hero_ids.includes(heroId)))
    .filter((row) => !excludeHeroIds.some((heroId) => row.hero_ids.includes(heroId)));
}

export function HeroCombStatsTable({
  columns,
  limit,
  hideHeader,
  hideIndex,
  minRankId,
  maxRankId,
  minMatches: minHeroMatches,
  minDate,
  maxDate,
  prevMinDate,
  prevMaxDate,
  gameMode,
  matchMode,
  accountIds,
}: {
  columns: string[];
  limit?: number;
  hideHeader?: boolean;
  hideIndex?: boolean;
  minRankId?: number;
  maxRankId?: number;
  minMatches?: number;
  minDate?: Dayjs;
  maxDate?: Dayjs;
  prevMinDate?: Dayjs;
  prevMaxDate?: Dayjs;
  gameMode?: GameMode;
  matchMode?: MatchMode;
  /** Only these players' matches. */
  accountIds?: number[];
}) {
  const { combSize: combSizeFilter, combsToShow, includeHeroIds, excludeHeroIds } = useHeroCombFilters(gameMode, limit);

  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(minDate, maxDate);
  const { minUnixTimestamp: prevMinTimestamp, maxUnixTimestamp: prevMaxTimestamp } = useNormalizedTimeRange(
    prevMinDate,
    prevMaxDate,
  );
  const hasPreviousInterval = prevMinDate != null && prevMaxDate != null;

  const baseQuery = {
    combSize: combSizeFilter,
    includeHeroIds: includeHeroIds.length > 0 ? includeHeroIds : undefined,
    excludeHeroIds: excludeHeroIds.length > 0 ? excludeHeroIds : undefined,
    minMatches: minHeroMatches ?? 0,
    minAverageBadge: minRankId,
    maxAverageBadge: maxRankId,
    gameMode,
    matchMode,
    accountIds,
  };
  const {
    data: heroData,
    isLoading,
    isError,
    refetch,
    isPlaceholderData,
  } = useQuery({
    ...heroCombStatsQueryOptions({ ...baseQuery, minUnixTimestamp: minUnixTimestamp ?? 0, maxUnixTimestamp }),
    // A changed filter keeps the old table on screen, washed out, until the new one lands.
    placeholderData: keepPreviousData,
  });
  const { data: prevHeroData } = useQuery({
    ...heroCombStatsQueryOptions({
      ...baseQuery,
      minUnixTimestamp: prevMinTimestamp ?? 0,
      maxUnixTimestamp: prevMaxTimestamp,
    }),
    enabled: hasPreviousInterval,
    placeholderData: keepPreviousData,
  });

  // A combination's share is its matches out of the matches of every listable combination, not only the rows shown,
  // so it keeps its meaning whatever "Show" is set to.
  const prevStatsMap =
    prevHeroData && prevShares(listableCombs(prevHeroData, combSizeFilter, includeHeroIds, excludeHeroIds));

  const [sortKey, setSortKey] = useQueryState("combo_sort", parseAsSortKey.withDefault("winRate"));
  const [sortDir, setSortDir] = useQueryState("combo_sort_dir", parseAsSortDir.withDefault("desc"));
  const { toggle: handleSort } = useSort<SortKey>(sortParams([sortKey, setSortKey], [sortDir, setSortDir]));

  // Sorted before the "Show" cut, so sorting by matches shows the most played combinations, not a reordered top 50.
  const sortedData = listableCombs(heroData, combSizeFilter, includeHeroIds, excludeHeroIds)
    .map((row) => ({
      row,
      // A raw win-rate sort would put every 100% combination with a dozen matches above
      // the ones proven over thousands. Share and match count order the same.
      score: sortKey === "winRate" ? shrunkWinRate(row.wins, row.matches) : row.matches,
    }))
    .sort((a, b) => (sortDir === "desc" ? b.score - a.score : a.score - b.score))
    .map(({ row }) => row);
  const sumMatches = sortedData.reduce((acc, row) => acc + row.matches, 0);
  const limitedData = sortedData.slice(0, combsToShow);
  // The bars run from zero to the largest share shown, so a rare combination draws a short bar, not an empty one.
  const maxShare = limitedData.reduce((max, row) => Math.max(max, row.matches / sumMatches), 0);
  const minWinrate = limitedData.reduce((min, row) => Math.min(min, row.wins / row.matches), 1);
  const maxWinrate = limitedData.reduce((max, row) => Math.max(max, row.wins / row.matches), 0);

  return (
    <>
      {includeHeroIds.length > combSizeFilter && (
        <p className="mx-auto text-sm text-muted-foreground">
          No combination can contain all {includeHeroIds.length} included heroes at a combination size of{" "}
          {combSizeFilter}. Increase the combination size to see results.
        </p>
      )}
      {isLoading ? (
        <LoadingState label="hero combinations" align="center" />
      ) : isError && !heroData ? (
        <ErrorState title="Hero combinations did not load" onRetry={() => void refetch()} />
      ) : (
        <StaleOverlay active={isPlaceholderData} label="hero combinations">
          <Table aria-label="Hero combinations">
            {!hideHeader && (
              <TableHeader tone="muted">
                <TableRow>
                  {!hideIndex && <TableHead className="text-center">#</TableHead>}
                  <TableHead>Hero Combination</TableHead>
                  {columns.includes("winRate") && (
                    <SortableHeader
                      label="Win Rate"
                      sortKey="winRate"
                      activeSortKey={sortKey}
                      sortDir={sortDir}
                      onSortChange={handleSort}
                      className="whitespace-normal"
                      description="Sorted by a confidence-adjusted win rate: a combination with few matches is pulled toward the average, so a lucky 100% over a dozen games does not outrank one proven over thousands."
                    />
                  )}
                  {columns.includes("pickRate") && (
                    <SortableHeader
                      label="Share of Combo Matches"
                      sortKey="share"
                      activeSortKey={sortKey}
                      sortDir={sortDir}
                      onSortChange={handleSort}
                      className="hidden whitespace-normal sm:table-cell"
                    />
                  )}
                  {columns.includes("totalMatches") && (
                    <SortableHeader
                      label="Total Matches"
                      sortKey="matches"
                      activeSortKey={sortKey}
                      sortDir={sortDir}
                      onSortChange={handleSort}
                      className="hidden sm:table-cell"
                    />
                  )}
                </TableRow>
              </TableHeader>
            )}
            <TableBody>
              {limitedData.length === 0 && (
                <TableEmptyRow
                  colSpan={
                    (hideIndex ? 1 : 2) +
                    ["winRate", "pickRate", "totalMatches"].filter((column) => columns.includes(column)).length
                  }
                >
                  No hero combinations with enough matches for these filters
                </TableEmptyRow>
              )}
              {limitedData.map((row, index) => {
                const winRate = row.wins / row.matches;
                const share = row.matches / sumMatches;
                const prev = prevStatsMap?.get(combKey(row.hero_ids));
                return (
                  <TableRow key={row.hero_ids.join("-")}>
                    {!hideIndex && <TableCell className="text-center font-semibold">{index + 1}</TableCell>}
                    {/* On a narrow screen the heroes fold onto more lines, so the rates stay in view. Wide, each hero takes
                        a slot of one fixed width and the plus one of its own, so the heroes of every row stand in
                        columns down the table, as in the item combos. */}
                    <TableCell className="whitespace-normal">
                      <Inline gap={0}>
                        {row.hero_ids.map((heroId, i) => (
                          <Inline key={heroId} gap={0} wrap="nowrap">
                            {i > 0 && (
                              <span aria-hidden="true" className="w-6 shrink-0 text-center text-muted-foreground">
                                +
                              </span>
                            )}
                            <HeroCell heroId={heroId} className="w-36 shrink-0" />
                          </Inline>
                        ))}
                      </Inline>
                    </TableCell>
                    {columns.includes("winRate") && (
                      <TableCell className="text-center">
                        <Tooltip
                          content={
                            <>
                              <TooltipStats variant="plain">
                                <TooltipStat label="Matches" value={row.matches.toLocaleString("en-US")} />
                                <TooltipStat label="Wins" value={row.wins.toLocaleString("en-US")} />
                                <TooltipStat label="Win rate" value={`${(winRate * 100).toFixed(2)}%`} />
                              </TooltipStats>
                              {prev !== undefined && (
                                <TooltipStats>
                                  <TooltipStat label="Previous" value={`${(prev.winrate * 100).toFixed(2)}%`} />
                                </TooltipStats>
                              )}
                            </>
                          }
                        >
                          <TooltipTarget display="block">
                            <ProgressBarWithLabel
                              min={minWinrate}
                              max={maxWinrate}
                              value={winRate}
                              color={CHART_COLOR.primary}
                              label={formatPercent(winRate)}
                              delta={prev !== undefined ? winRate - prev.winrate : undefined}
                            />
                          </TooltipTarget>
                        </Tooltip>
                      </TableCell>
                    )}
                    {/* The share (matches of this combination out of the matches of every listed combination) and the matches
                    are secondary (the win rate tooltip has the matches): on a phone they give
                    their width to the heroes and the win rate. */}
                    {columns.includes("pickRate") && (
                      <TableCell className="hidden text-center sm:table-cell">
                        <Tooltip
                          content={
                            <>
                              <TooltipStats variant="plain">
                                <TooltipStat
                                  label="Matches"
                                  value={`${row.matches.toLocaleString("en-US")} of ${sumMatches.toLocaleString("en-US")}`}
                                />
                                <TooltipStat label="Share" value={formatFineShare(share)} />
                              </TooltipStats>
                              {prev !== undefined && (
                                <TooltipStats>
                                  <TooltipStat label="Previous" value={formatFineShare(prev.share)} />
                                </TooltipStats>
                              )}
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
                      <TableCell className="hidden text-center sm:table-cell">
                        {row.matches.toLocaleString("en-US")}
                      </TableCell>
                    )}
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </StaleOverlay>
      )}
    </>
  );
}
