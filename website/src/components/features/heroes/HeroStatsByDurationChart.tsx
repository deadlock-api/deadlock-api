import { keepPreviousData, useQueries } from "@tanstack/react-query";
import { useMemo } from "react";
import { CartesianGrid, Line, LineChart, Tooltip, XAxis, YAxis } from "recharts";

import { ChartHeroSelector } from "~/components/domain/selectors/ChartHeroSelector";
import { type HeroBucketRow, HeroBucketTable } from "~/components/features/heroes/HeroBucketTable";
import { ChartCard } from "~/components/patterns/charts/ChartCard";
import { ChartLegend, ChartLegendItem } from "~/components/patterns/charts/ChartLegend";
import { ChartReading, ChartReadings } from "~/components/patterns/charts/ChartReadings";
import { ChartSidebarLayout } from "~/components/patterns/charts/ChartSidebarLayout";
import { ChartEmpty, ChartError, ChartLoading } from "~/components/patterns/charts/ChartStates";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_ACTIVE_DOT,
  CHART_COLOR,
  CHART_GRID,
  CHART_X_AXIS,
  CHART_X_LABEL,
  CHART_Y_AXIS,
} from "~/components/patterns/charts/theme";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import type { Dayjs } from "~/dayjs";
import { useHeroColorMap } from "~/hooks/useChartHeroVisibility";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { sampleFloor } from "~/lib/account-filter";
import { formatCompactAxisTick, niceTicks } from "~/lib/chart-axis";
import { DURATION_BUCKETS, MIN_MATCHES_PER_BUCKET } from "~/lib/constants";
import type { GameMode, MatchMode } from "~/lib/game-mode";
import { formatTrendValue, HERO_TREND_LABELS } from "~/lib/hero-trends";
import { heroChartStatsQueryOptions } from "~/queries/hero-stats-query";
import { type HERO_STATS, hero_stats_transform } from "~/types/api_hero_stats";

import { useHeroChartSelection } from "./useHeroChartSelection";

interface HeroStatsByDurationChartProps {
  heroStat: (typeof HERO_STATS)[number];
  minRankId?: number;
  maxRankId?: number;
  minHeroMatches?: number;
  minHeroMatchesTotal?: number;
  minDate?: Dayjs;
  maxDate?: Dayjs;
  gameMode?: GameMode;
  matchMode?: MatchMode;
  /** Only these players' matches. */
  accountIds?: number[];
}

export function HeroStatsByDurationChart({
  heroStat,
  minRankId,
  maxRankId,
  minHeroMatches,
  minHeroMatchesTotal,
  minDate,
  maxDate,
  gameMode,
  matchMode,
  accountIds,
}: HeroStatsByDurationChartProps) {
  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(minDate, maxDate);

  const {
    data: bucketData,
    isLoading: isLoadingBuckets,
    isError: isErrorBuckets,
    isFetching,
    isPlaceholderData,
    refetch,
  } = useQueries({
    combine: (queries) => ({
      data: queries.map((query) => query.data),
      isLoading: queries.some((query) => query.isLoading),
      isError: queries.some((query) => query.isError),
      isFetching: queries.some((query) => query.isFetching),
      isPlaceholderData: queries.some((query) => query.isPlaceholderData),
      refetch: () => Promise.all(queries.map((query) => query.refetch())),
    }),
    queries: DURATION_BUCKETS.map((bucket) => {
      const heroStatsByDurationQuery = {
        minHeroMatches,
        minHeroMatchesTotal,
        minAverageBadge: minRankId,
        maxAverageBadge: maxRankId,
        minUnixTimestamp: minUnixTimestamp ?? 0,
        maxUnixTimestamp,
        minDurationS: bucket.minS,
        maxDurationS: bucket.maxS,
        bucket: "no_bucket" as const,
        gameMode,
        matchMode,
        accountIds,
      };
      // A changed filter keeps the old chart on screen, washed out, until the new one lands.
      return {
        ...heroChartStatsQueryOptions("by-duration", heroStatsByDurationQuery),
        placeholderData: keepPreviousData,
      };
    }),
  });

  const { heroIdMap, isLoadingHeroes, isErrorHeroes, refetchHeroes, isFetchingHeroes } = useHeroColorMap();

  const isLoading = isLoadingBuckets || isLoadingHeroes;
  const allLoaded = bucketData.every((data) => data != null);

  const requiresSampleFloor = !["matches", "wins", "losses"].includes(heroStat);

  const formattedData = useMemo(() => {
    if (!allLoaded) return [];

    return DURATION_BUCKETS.map((bucket, i) => {
      const queryData = bucketData[i];
      if (!queryData) return { label: bucket.label };

      const row: Record<string, string | number> = { label: bucket.label };
      for (const entry of queryData) {
        if (requiresSampleFloor && entry.matches < sampleFloor(MIN_MATCHES_PER_BUCKET, accountIds)) continue;
        const statValue = hero_stats_transform(entry, heroStat);
        if (Number.isFinite(statValue)) row[entry.hero_id] = statValue;
      }
      return row;
    });
  }, [allLoaded, bucketData, heroStat, requiresSampleFloor, accountIds]);

  const heroIdsWithData = useMemo(
    () => [
      ...new Set(
        formattedData.flatMap((row) =>
          Object.keys(row)
            .filter((key) => key !== "label")
            .map(Number),
        ),
      ),
    ],
    [formattedData],
  );
  const { allHeroIds, selectedIds, pickerHeroes, setVisibleHeroes } = useHeroChartSelection(heroIdMap, heroIdsWithData);

  const tableRows = useMemo<HeroBucketRow[]>(
    () =>
      allHeroIds.map((heroId) => ({
        heroId,
        name: heroIdMap[heroId]?.name ?? `Hero ${heroId}`,
        values: formattedData.map((row) => {
          const value = row[heroId];
          return typeof value === "number" ? value : null;
        }),
      })),
    [allHeroIds, heroIdMap, formattedData],
  );

  const yTicks = useMemo(() => {
    const values = formattedData.flatMap((row) =>
      selectedIds.flatMap((heroId) => {
        const value = row[heroId];
        return typeof value === "number" ? [value] : [];
      }),
    );
    return values.length > 0 ? niceTicks(Math.min(...values), Math.max(...values), 8) : [0, 1];
  }, [formattedData, selectedIds]);

  return (
    <StaleOverlay active={isPlaceholderData} label="hero duration data">
      {isLoading ? (
        <ChartLoading label="hero duration data" size="xl" />
      ) : isErrorBuckets || isErrorHeroes ? (
        <ChartError
          label="hero duration data"
          retrying={isFetching || isFetchingHeroes}
          onRetry={() => {
            if (isErrorBuckets) void refetch();
            if (isErrorHeroes) void refetchHeroes();
          }}
        />
      ) : (
        <div className="flex flex-col gap-3">
          <ChartSidebarLayout
            sidebar={
              <ChartHeroSelector
                heroes={pickerHeroes}
                availableHeroIds={allHeroIds}
                value={selectedIds}
                onValueChange={setVisibleHeroes}
              />
            }
          >
            <ChartCard aria-label="Duration chart" title={`${HERO_TREND_LABELS[heroStat]} by match duration`}>
              {selectedIds.length > 0 && (
                <ChartLegend label="Selected heroes" className="px-3 pt-2 select-none">
                  {selectedIds.map((heroId) => (
                    <ChartLegendItem key={heroId} color={heroIdMap[heroId]?.color ?? CHART_COLOR.fallback} shape="line">
                      {heroIdMap[heroId]?.name ?? `Hero ${heroId}`}
                    </ChartLegendItem>
                  ))}
                </ChartLegend>
              )}
              {selectedIds.length === 0 ? (
                <ChartEmpty
                  size="xl"
                  label="duration data"
                  title={allHeroIds.length ? "Choose heroes to compare" : "No duration data for these filters"}
                  description={
                    allHeroIds.length
                      ? "Select heroes in the picker or use Show all."
                      : "Try a wider date range or fewer filters."
                  }
                />
              ) : (
                <ChartSurface variant="flush" size="xl" label={`${HERO_TREND_LABELS[heroStat]} by match duration`}>
                  <LineChart data={formattedData} margin={{ top: 16, right: 12, bottom: 8, left: 0 }}>
                    <CartesianGrid {...CHART_GRID} verticalCoordinatesGenerator={() => []} />
                    <XAxis
                      {...CHART_X_AXIS}
                      dataKey="label"
                      padding={{ left: 16, right: 16 }}
                      label={{ ...CHART_X_LABEL, value: "Match Duration" }}
                    />
                    <YAxis
                      {...CHART_Y_AXIS}
                      domain={[yTicks[0], yTicks[yTicks.length - 1]]}
                      ticks={yTicks}
                      tickFormatter={(value: number) => {
                        const text = formatCompactAxisTick(value, yTicks.length > 1 ? yTicks[1] - yTicks[0] : 0);
                        return heroStat === "winrate" ? `${text}%` : text;
                      }}
                    />
                    <Tooltip
                      wrapperStyle={{ pointerEvents: "auto" }}
                      isAnimationActive={false}
                      content={({ active, payload, label }) => {
                        if (!active || !payload?.length) return null;
                        return (
                          <ChartReadings title={String(label)}>
                            {payload.map((entry) => (
                              <ChartReading key={String(entry.dataKey)} label={String(entry.name)} color={entry.color}>
                                {formatTrendValue(Number(entry.value), heroStat)}
                              </ChartReading>
                            ))}
                          </ChartReadings>
                        );
                      }}
                    />
                    {selectedIds.map((heroId) => (
                      <Line
                        key={heroId}
                        type="linear"
                        dataKey={heroId}
                        stroke={heroIdMap[heroId]?.color || CHART_COLOR.fallback}
                        // In the hero's color, so a lone point beside a gap still says whose it is.
                        dot={{ ...CHART_ACTIVE_DOT, fill: heroIdMap[heroId]?.color || CHART_COLOR.fallback }}
                        activeDot={{ r: 6 }}
                        strokeWidth={2}
                        name={heroIdMap[heroId]?.name}
                        isAnimationActive={false}
                        connectNulls={false}
                      />
                    ))}
                  </LineChart>
                </ChartSurface>
              )}
            </ChartCard>
          </ChartSidebarLayout>
          {tableRows.length > 0 && (
            <HeroBucketTable
              title={`${HERO_TREND_LABELS[heroStat]} by match duration · all heroes`}
              buckets={DURATION_BUCKETS.map((bucket) => bucket.label)}
              rows={tableRows}
              format={(value) =>
                // Fixed decimals, so the rates line up down a column.
                heroStat === "winrate" ? `${value.toFixed(2)}%` : formatTrendValue(value, heroStat)
              }
            />
          )}
        </div>
      )}
    </StaleOverlay>
  );
}
