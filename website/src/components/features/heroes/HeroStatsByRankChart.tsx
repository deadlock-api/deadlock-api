import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { CartesianGrid, Scatter, ScatterChart, type ScatterProps, Tooltip, XAxis, YAxis } from "recharts";

import { ChartHeroSelector } from "~/components/domain/selectors/ChartHeroSelector";
import { type HeroBucketRow, HeroBucketTable } from "~/components/features/heroes/HeroBucketTable";
import { ChartCard } from "~/components/patterns/charts/ChartCard";
import { ChartLegend, ChartLegendItem, ChartSwatch } from "~/components/patterns/charts/ChartLegend";
import { ChartSidebarLayout } from "~/components/patterns/charts/ChartSidebarLayout";
import { ChartEmpty, ChartError, ChartLoading } from "~/components/patterns/charts/ChartStates";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_COLOR,
  CHART_GRID,
  CHART_X_AXIS,
  CHART_X_LABEL,
  CHART_Y_AXIS,
  CHART_Y_LABEL,
} from "~/components/patterns/charts/theme";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { TooltipCard, TooltipHeader, TooltipStat, TooltipStats } from "~/components/ui/tooltip";
import type { Dayjs } from "~/dayjs";
import { useHeroColorMap } from "~/hooks/useChartHeroVisibility";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { banMatchesByBucket } from "~/lib/ban-rate";
import { niceTicks } from "~/lib/chart-axis";
import { getPickrateMultiplier } from "~/lib/constants";
import type { GameMode, MatchMode } from "~/lib/game-mode";
import { heroPickRate } from "~/lib/hero-pick-rate";
import { HERO_TREND_LABELS } from "~/lib/hero-trends";
import { getRankImageUrl } from "~/lib/rank-utils";
import { heroBanStatsQueryOptions } from "~/queries/hero-ban-stats-query";
import { type HeroChartStats, heroRankStatsQueryOptions } from "~/queries/hero-stats-query";
import { ranksQueryOptions } from "~/queries/ranks-query";
import { type ByRankStat, hero_stats_transform } from "~/types/api_hero_stats";

import { useHeroChartSelection } from "./useHeroChartSelection";

interface HeroStatsByRankChartProps {
  minHeroMatches?: number;
  minHeroMatchesTotal?: number;
  minDate?: Dayjs;
  maxDate?: Dayjs;
  gameMode?: GameMode;
  matchMode?: MatchMode;
  /** Only these players' matches; ban rates stay everyone's. */
  accountIds?: number[];
  xStat?: ByRankStat;
  yStat?: ByRankStat;
}

interface DataPoint {
  badge: number;
  xValue: number;
  yValue: number;
  rankName: string;
  subtier: number;
  matches: number;
  badgeImageUrl?: string;
  heroName: string;
  heroColor: string;
}

function formatByRankValue(stat: ByRankStat, value: number): string {
  if (stat === "winrate" || stat === "pickrate" || stat === "ban_rate") return `${value.toFixed(2)}%`;
  // One locale, so the server renders the same digits the browser hydrates.
  if (stat === "net_worth_per_match" || stat === "wins" || stat === "losses" || stat === "matches")
    return value.toLocaleString("en-US", { maximumFractionDigits: 0 });
  return value.toFixed(1);
}

function formatStatLabel(stat: ByRankStat): string {
  if (stat === "pickrate") return "Pick Rate (%)";
  if (stat === "winrate") return "Win Rate (%)";
  if (stat === "ban_rate") return "Ban Rate (%)";
  return stat.replace(/_/g, " ").replace(/\b\w/g, (c) => c.toUpperCase());
}

function tickFormatter(stat: ByRankStat): (v: number) => string {
  const format = (v: number) => v.toLocaleString("en-US", { maximumFractionDigits: 2 });
  if (stat === "winrate" || stat === "pickrate" || stat === "ban_rate") return (v) => `${format(v)}%`;
  return format;
}

function BadgePoint(props: ScatterProps) {
  const { cx, cy, payload } = props as { cx: number; cy: number; payload: DataPoint };
  const imgUrl = payload.badgeImageUrl;
  if (!imgUrl) return <circle cx={cx} cy={cy} r={6} fill={payload.heroColor} stroke={CHART_COLOR.surface} />;
  // Every hero's points are the same rank badges: a circle in the hero's color says whose trail a point is on.
  return (
    <g>
      <circle cx={cx} cy={cy} r={17} fill={CHART_COLOR.surface} stroke={payload.heroColor} strokeWidth={3} />
      <image x={cx - 14} y={cy - 14} width={28} height={28} href={imgUrl} />
    </g>
  );
}

function CustomTooltip({
  active,
  payload,
  xStat,
  yStat,
}: {
  active?: boolean;
  payload?: { payload: DataPoint; name: string; color: string }[];
  xStat: ByRankStat;
  yStat: ByRankStat;
}) {
  if (!active || !payload?.length) return null;
  const data = payload[0].payload;
  return (
    <TooltipCard>
      <TooltipHeader
        leading={
          data.badgeImageUrl && <img src={data.badgeImageUrl} alt={data.rankName} className="size-6 object-contain" />
        }
        title={
          <span className="flex items-center gap-1.5">
            <ChartSwatch color={data.heroColor} />
            {data.heroName}
          </span>
        }
        subtitle={data.rankName}
      />
      <TooltipStats>
        <TooltipStat label={formatStatLabel(xStat)} value={formatByRankValue(xStat, data.xValue)} />
        <TooltipStat label={formatStatLabel(yStat)} value={formatByRankValue(yStat, data.yValue)} />
        <TooltipStat label="Matches" value={data.matches.toLocaleString("en-US")} />
      </TooltipStats>
    </TooltipCard>
  );
}

function getStatValue(
  stat: ByRankStat,
  agg: AggregatedTier,
  pickrateMultiplier: number,
  banRateByTier: Map<number, Map<number, number>> | undefined,
  heroId: number,
  tier: number,
): number {
  if (stat === "ban_rate") return banRateByTier?.get(tier)?.get(heroId) ?? 0;
  if (stat === "pickrate") return heroPickRate(agg, pickrateMultiplier) * 100;
  return hero_stats_transform(agg, stat);
}

interface AggregatedTier {
  wins: number;
  losses: number;
  matches: number;
  bucket_matches_since_first_day: number;
  players: number;
  total_kills: number;
  total_deaths: number;
  total_assists: number;
  total_net_worth: number;
  total_last_hits: number;
  total_denies: number;
  total_permanent_buffs: number;
  permanent_buff_matches: number;
}

function newAggregatedTier(): AggregatedTier {
  return {
    wins: 0,
    losses: 0,
    matches: 0,
    bucket_matches_since_first_day: 0,
    players: 0,
    total_kills: 0,
    total_deaths: 0,
    total_assists: 0,
    total_net_worth: 0,
    total_last_hits: 0,
    total_denies: 0,
    total_permanent_buffs: 0,
    permanent_buff_matches: 0,
  };
}

function addToAggregatedTier(agg: AggregatedTier, entry: HeroChartStats): void {
  agg.wins += entry.wins;
  agg.losses += entry.losses;
  agg.matches += entry.matches;
  agg.bucket_matches_since_first_day += entry.bucket_matches_since_first_day;
  agg.total_kills += entry.total_kills;
  agg.total_deaths += entry.total_deaths;
  agg.total_assists += entry.total_assists;
  agg.total_net_worth += entry.total_net_worth;
  agg.total_last_hits += entry.total_last_hits;
  agg.total_denies += entry.total_denies;
  agg.total_permanent_buffs += entry.total_permanent_buffs;
  agg.permanent_buff_matches += entry.permanent_buff_matches;
}

export function HeroStatsByRankChart({
  minHeroMatches,
  minHeroMatchesTotal,
  minDate,
  maxDate,
  gameMode,
  matchMode,
  accountIds,
  xStat = "pickrate",
  yStat = "winrate",
}: HeroStatsByRankChartProps) {
  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(minDate, maxDate);

  const needsBanData = xStat === "ban_rate" || yStat === "ban_rate";

  const heroStatsByRankQuery = {
    minHeroMatches,
    minHeroMatchesTotal,
    minUnixTimestamp: minUnixTimestamp ?? 0,
    maxUnixTimestamp,
    bucket: "avg_badge" as const,
    gameMode,
    matchMode,
    accountIds,
  };
  const {
    data: heroData,
    isLoading: isLoadingHeroStats,
    isError: isErrorHeroStats,
    isFetching: isFetchingHeroStats,
    refetch: refetchHeroStats,
    isPlaceholderData: isStaleHeroStats,
  } = useQuery({
    ...heroRankStatsQueryOptions(heroStatsByRankQuery),
    // A changed filter keeps the old chart on screen, washed out, until the new one lands.
    placeholderData: keepPreviousData,
  });

  const banStatsByRankQuery = {
    bucket: "avg_badge" as const,
    minAverageBadge: undefined,
    maxAverageBadge: undefined,
    minUnixTimestamp: minUnixTimestamp ?? 0,
    maxUnixTimestamp,
    matchMode,
  };
  const {
    data: banData,
    isLoading: isLoadingBanStats,
    isError: isErrorBanStats,
    isFetching: isFetchingBanStats,
    refetch: refetchBanStats,
    isPlaceholderData: isStaleBanStats,
  } = useQuery({
    ...heroBanStatsQueryOptions(banStatsByRankQuery),
    enabled: needsBanData,
    placeholderData: keepPreviousData,
  });

  const banRateByTier = useMemo(() => {
    if (!banData) return undefined;
    // Aggregate subtier buckets into tiers before computing rates
    const tierMatches = new Map<number, number>();
    for (const [bucket, matches] of banMatchesByBucket(banData)) {
      const tier = Math.floor(bucket / 10);
      tierMatches.set(tier, (tierMatches.get(tier) ?? 0) + matches);
    }
    const tierHeroBans = new Map<number, Map<number, number>>();
    for (const row of banData) {
      const tier = Math.floor(row.bucket / 10);
      if (!tierHeroBans.has(tier)) tierHeroBans.set(tier, new Map());
      const heroMap = tierHeroBans.get(tier)!;
      heroMap.set(row.hero_id, (heroMap.get(row.hero_id) ?? 0) + row.bans);
    }
    const result = new Map<number, Map<number, number>>();
    for (const [tier, heroMap] of tierHeroBans) {
      const totalMatches = tierMatches.get(tier) ?? 0;
      const rateMap = new Map<number, number>();
      for (const [heroId, bans] of heroMap) {
        rateMap.set(heroId, totalMatches > 0 ? (bans / totalMatches) * 100 : 0);
      }
      result.set(tier, rateMap);
    }
    return result;
  }, [banData]);

  const {
    data: ranksData,
    isLoading: isLoadingRanks,
    isError: isErrorRanks,
    isFetching: isFetchingRanks,
    refetch: refetchRanks,
  } = useQuery(ranksQueryOptions);

  const { heroIdMap, isLoadingHeroes, isErrorHeroes, refetchHeroes, isFetchingHeroes } = useHeroColorMap();

  // Aggregate subtiers into tiers per hero (only depends on raw data)
  const tierAggByHero = useMemo(() => {
    if (!heroData) return {};
    const tierAgg: Record<number, Record<number, AggregatedTier>> = {};
    for (const entry of heroData) {
      const tier = Math.floor(entry.bucket / 10);
      if (!tierAgg[entry.hero_id]) tierAgg[entry.hero_id] = {};
      if (!tierAgg[entry.hero_id][tier]) tierAgg[entry.hero_id][tier] = newAggregatedTier();
      addToAggregatedTier(tierAgg[entry.hero_id][tier], entry);
    }
    return tierAgg;
  }, [heroData]);

  // Convert aggregated tiers to data points (depends on display settings)
  const heroDataByHero = useMemo(() => {
    const grouped: Record<number, DataPoint[]> = {};
    for (const [heroIdStr, tiers] of Object.entries(tierAggByHero)) {
      const heroId = Number(heroIdStr);
      grouped[heroId] = [];
      for (const [tierStr, agg] of Object.entries(tiers)) {
        const tier = Number(tierStr);
        const badge = tier * 10 + 6;
        const rank = ranksData?.find((candidate) => candidate.tier === tier);
        const hero = heroIdMap[heroId];
        grouped[heroId].push({
          badge,
          xValue: getStatValue(xStat, agg, getPickrateMultiplier(gameMode, accountIds), banRateByTier, heroId, tier),
          yValue: getStatValue(yStat, agg, getPickrateMultiplier(gameMode, accountIds), banRateByTier, heroId, tier),
          rankName: rank?.name ?? `Rank ${tier}`,
          subtier: 6,
          matches: agg.matches,
          badgeImageUrl: getRankImageUrl(rank) ?? undefined,
          heroName: hero?.name ?? `Hero ${heroId}`,
          heroColor: hero?.color ?? CHART_COLOR.fallback,
        });
      }
      grouped[heroId].sort((a, b) => a.badge - b.badge);
    }
    return grouped;
  }, [tierAggByHero, ranksData, gameMode, accountIds, heroIdMap, xStat, yStat, banRateByTier]);

  const heroIdsWithData = useMemo(
    () =>
      Object.keys(heroDataByHero)
        .map(Number)
        .filter((id) => heroDataByHero[id]?.length),
    [heroDataByHero],
  );

  const { allHeroIds, selectedIds, pickerHeroes, setVisibleHeroes } = useHeroChartSelection(heroIdMap, heroIdsWithData);

  // Every hero's y reading per rank, for the table under the chart.
  const tableTiers = useMemo(
    () =>
      [...new Set(Object.values(heroDataByHero).flatMap((points) => points.map((point) => point.badge)))]
        .sort((a, b) => a - b)
        .map((badge) => ({ badge, name: ranksData?.find((rank) => rank.tier === Math.floor(badge / 10))?.name })),
    [heroDataByHero, ranksData],
  );
  const tableRows = useMemo<HeroBucketRow[]>(
    () =>
      allHeroIds.map((heroId) => ({
        heroId,
        name: heroIdMap[heroId]?.name ?? `Hero ${heroId}`,
        values: tableTiers.map(
          ({ badge }) => heroDataByHero[heroId]?.find((point) => point.badge === badge)?.yValue ?? null,
        ),
      })),
    [allHeroIds, heroIdMap, heroDataByHero, tableTiers],
  );

  const [xTicks, yTicks] = useMemo(() => {
    const points = selectedIds.flatMap((id) => heroDataByHero[id] ?? []);
    const xs = points.map((point) => point.xValue);
    const ys = points.map((point) => point.yValue);
    return points.length > 0
      ? [niceTicks(Math.min(...xs), Math.max(...xs), 6), niceTicks(Math.min(...ys), Math.max(...ys), 6)]
      : [
          [0, 1],
          [0, 1],
        ];
  }, [selectedIds, heroDataByHero]);

  const isLoading = isLoadingHeroStats || isLoadingRanks || isLoadingHeroes || isLoadingBanStats;

  return (
    <StaleOverlay active={isStaleHeroStats || (needsBanData && isStaleBanStats)} label="hero rank data">
      {isLoading ? (
        <ChartLoading label="hero rank data" size="xl" />
      ) : isErrorHeroStats || isErrorRanks || isErrorHeroes || (needsBanData && isErrorBanStats) ? (
        <ChartError
          label="hero rank data"
          retrying={isFetchingHeroStats || isFetchingRanks || isFetchingHeroes || (needsBanData && isFetchingBanStats)}
          onRetry={() => {
            if (isErrorHeroStats) void refetchHeroStats();
            if (isErrorRanks) void refetchRanks();
            if (isErrorHeroes) void refetchHeroes();
            if (needsBanData && isErrorBanStats) void refetchBanStats();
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
            <ChartCard aria-label="Rank comparison chart" title="Hero performance by rank">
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
                  label="rank data"
                  title={allHeroIds.length ? "Choose heroes to compare" : "No rank data for these filters"}
                  description={
                    allHeroIds.length
                      ? "Select heroes in the picker or use Show all."
                      : "Try a wider date range or fewer filters."
                  }
                />
              ) : (
                <ChartSurface
                  variant="flush"
                  size="xl"
                  label={`${formatStatLabel(yStat)} against ${formatStatLabel(xStat)} by rank`}
                >
                  <ScatterChart margin={{ top: 20, right: 30, bottom: 8, left: 0 }}>
                    <CartesianGrid {...CHART_GRID} vertical />
                    <XAxis
                      {...CHART_X_AXIS}
                      type="number"
                      dataKey="xValue"
                      name={formatStatLabel(xStat)}
                      domain={[xTicks[0], xTicks[xTicks.length - 1]]}
                      ticks={xTicks}
                      label={{ ...CHART_X_LABEL, value: formatStatLabel(xStat) }}
                      tickFormatter={tickFormatter(xStat)}
                    />
                    <YAxis
                      {...CHART_Y_AXIS}
                      type="number"
                      dataKey="yValue"
                      name={formatStatLabel(yStat)}
                      label={{ ...CHART_Y_LABEL, value: formatStatLabel(yStat) }}
                      domain={[yTicks[0], yTicks[yTicks.length - 1]]}
                      ticks={yTicks}
                      tickFormatter={tickFormatter(yStat)}
                    />
                    <Tooltip isAnimationActive={false} content={<CustomTooltip xStat={xStat} yStat={yStat} />} />
                    {selectedIds.map((heroId) => (
                      <Scatter
                        key={heroId}
                        name={heroIdMap[heroId]?.name ?? `Hero ${heroId}`}
                        dataKey={heroId}
                        data={heroDataByHero[heroId]}
                        fill={heroIdMap[heroId]?.color ?? CHART_COLOR.fallback}
                        line={{ stroke: heroIdMap[heroId]?.color ?? CHART_COLOR.fallback, strokeWidth: 2 }}
                        shape={<BadgePoint />}
                        isAnimationActive={false}
                      />
                    ))}
                  </ScatterChart>
                </ChartSurface>
              )}
            </ChartCard>
          </ChartSidebarLayout>
          {tableRows.length > 0 && (
            <HeroBucketTable
              title={`${yStat === "pickrate" ? "Pick rate" : HERO_TREND_LABELS[yStat]} by rank · all heroes`}
              buckets={tableTiers.map(({ badge, name }) => name ?? `Rank ${Math.floor(badge / 10)}`)}
              rows={tableRows}
              format={(value) => formatByRankValue(yStat, value)}
            />
          )}
        </div>
      )}
    </StaleOverlay>
  );
}
