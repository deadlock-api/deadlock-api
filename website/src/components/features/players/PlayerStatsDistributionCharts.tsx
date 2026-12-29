import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Coins, Flame, HeartPulse, Sparkles, Swords, type LucideIcon, Wheat } from "lucide-react";
import { useState } from "react";

import { ChartLegend, ChartLegendItem } from "~/components/patterns/charts/ChartLegend";
import { CHART_COLOR } from "~/components/patterns/charts/theme";
import { Disclosure } from "~/components/patterns/content/Disclosure";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import type { Dayjs } from "~/dayjs";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import type { GameMode, MatchMode } from "~/lib/game-mode";
import type { MetricDistribution } from "~/lib/metric-distribution";
import {
  PLAYER_BUFF_METRICS,
  PLAYER_METRIC_CATEGORIES,
  PLAYER_METRICS,
  PLAYER_PREBASE_METRICS,
  type PlayerMetricCategory,
  type PlayerMetricDefinition,
  playerMetricsFor,
} from "~/lib/player-metrics";
import { playerStatsMetricsQueryOptions } from "~/queries/player-stats-metrics-query";

import { PlayerMetricDistributionCard } from "./PlayerMetricDistributionCard";
import { PlayerMetricDistributionDialog } from "./PlayerMetricDistributionDialog";

const CATEGORY_ICON: Record<PlayerMetricCategory, LucideIcon> = {
  Combat: Swords,
  Farming: Wheat,
  Economy: Coins,
  Damage: Flame,
  Healing: HeartPulse,
  "Permanent Buffs": Sparkles,
};

/** The pre-base damage follows the other objective damage metrics. */
const ALL_METRICS: PlayerMetricDefinition[] = [
  ...PLAYER_METRICS.toSpliced(
    PLAYER_METRICS.findIndex((metric) => metric.key === "boss_damage_per_min") + 1,
    0,
    ...PLAYER_PREBASE_METRICS,
  ),
  ...PLAYER_BUFF_METRICS,
];
const BUFF_KEYS = new Set(PLAYER_BUFF_METRICS.map((metric) => metric.key));
const PREBASE_KEYS = new Set(PLAYER_PREBASE_METRICS.map((metric) => metric.key));

/** Open on arrival. Every chart at once ran to 6,600px on a phone; the rest open on demand. */
const DEFAULT_OPEN: PlayerMetricCategory[] = ["Combat"];

export function PlayerStatsDistributionCharts({
  heroId,
  gameMode,
  matchMode,
  minRankId,
  maxRankId,
  minDate,
  maxDate,
  accountIds,
}: {
  heroId?: number | null;
  gameMode?: GameMode;
  matchMode?: MatchMode;
  minRankId?: number;
  maxRankId?: number;
  minDate?: Dayjs;
  maxDate?: Dayjs;
  /** The patron's own account, from `useAccountFilter`; everyone's matches when unset. */
  accountIds?: number[];
}) {
  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(minDate, maxDate);
  const [selectedIndex, setSelectedIndex] = useState<number | null>(null);
  const [openCategories, setOpenCategories] = useState<ReadonlySet<PlayerMetricCategory>>(() => new Set(DEFAULT_OPEN));
  const setCategoryOpen = (category: PlayerMetricCategory, open: boolean) =>
    setOpenCategories((current) => {
      const next = new Set(current);
      if (open) next.add(category);
      else next.delete(category);
      return next;
    });

  const params = {
    heroIds: heroId != null ? String(heroId) : undefined,
    gameMode: gameMode ?? undefined,
    matchMode,
    minAverageBadge: minRankId,
    maxAverageBadge: maxRankId,
    minUnixTimestamp: minUnixTimestamp ?? 0,
    maxUnixTimestamp,
    accountIds,
  };
  // A filter change keeps the charts on screen, washed out, until the new answer is in: the page never collapses.
  const { data, isLoading, isError, isPlaceholderData, refetch } = useQuery({
    ...playerStatsMetricsQueryOptions(params),
    placeholderData: keepPreviousData,
  });
  // Street Brawl has no soul economy: its net worth distributions would describe fixed round grants. It has no base
  // either, so no pre-base damage.
  const metricsShown = playerMetricsFor(ALL_METRICS, gameMode).filter(
    (metric) => gameMode !== "street_brawl" || !PREBASE_KEYS.has(metric.key),
  );
  const selectedMetric = selectedIndex != null ? (metricsShown[selectedIndex] ?? null) : null;
  // The buff metrics cost a second, heavier request, made once their section or one of their charts is open.
  const buffsShown =
    openCategories.has("Permanent Buffs") || (selectedMetric != null && BUFF_KEYS.has(selectedMetric.key));
  const buffQuery = useQuery({
    ...playerStatsMetricsQueryOptions({ ...params, includeBuffMetrics: true }),
    enabled: buffsShown,
    placeholderData: keepPreviousData,
  });
  // So does the pre-base damage, once the Damage section or its chart is open.
  const prebaseShown =
    gameMode !== "street_brawl" &&
    (openCategories.has("Damage") || (selectedMetric != null && PREBASE_KEYS.has(selectedMetric.key)));
  const prebaseQuery = useQuery({
    ...playerStatsMetricsQueryOptions({ ...params, includePrebaseMetrics: true }),
    enabled: prebaseShown,
    placeholderData: keepPreviousData,
  });
  const prebaseFailed = prebaseShown && prebaseQuery.isError && !prebaseQuery.data;
  const responseOf = (metric: PlayerMetricDefinition) => {
    if (BUFF_KEYS.has(metric.key)) return buffQuery.data;
    return PREBASE_KEYS.has(metric.key) ? prebaseQuery.data : data;
  };
  /** A metric's distribution; one the filtered matches never recorded (a pickup time before the update) is missing. */
  const valuesOf = (metric: PlayerMetricDefinition): MetricDistribution | undefined => {
    const values = responseOf(metric)?.[metric.key];
    return values?.avg == null ? undefined : values;
  };

  const groupedMetrics = PLAYER_METRIC_CATEGORIES.map((category) => ({
    category,
    metrics: metricsShown.filter((m) => m.category === category),
  })).filter((group) => group.metrics.length > 0);

  if (isLoading) {
    return <LoadingState label="player stat distributions" align="center" />;
  }

  if (isError && !data) {
    return <ErrorState title="Player stat distributions did not load" onRetry={() => void refetch()} />;
  }

  const metricAt = (index: number) => metricsShown[(index + metricsShown.length) % metricsShown.length] ?? null;
  const step = (delta: number) =>
    setSelectedIndex((i) => (i == null ? i : (i + delta + metricsShown.length) % metricsShown.length));

  return (
    <div className="flex flex-col gap-6">
      {/* The key to every chart below, once, as plain text: no bar around it. */}
      <ChartLegend>
        <ChartLegendItem color={CHART_COLOR.primary} shape="band">
          Approximate distribution shape
        </ChartLegendItem>
        <ChartLegendItem color={CHART_COLOR.primary} shape="dashed">
          Average
        </ChartLegendItem>
        <ChartLegendItem color={CHART_COLOR.reference} shape="dashed">
          Median
        </ChartLegendItem>
        <ChartLegendItem color={CHART_COLOR.reference} shape="dotted">
          P25 / P75
        </ChartLegendItem>
      </ChartLegend>

      <StaleOverlay
        active={
          isPlaceholderData ||
          (buffsShown && buffQuery.isPlaceholderData) ||
          (prebaseShown && prebaseQuery.isPlaceholderData)
        }
        label="player stat distributions"
        className="flex flex-col gap-3"
      >
        {groupedMetrics.map(({ category, metrics }) => {
          const Icon = CATEGORY_ICON[category];
          const open = openCategories.has(category);
          const isBuffs = category === "Permanent Buffs";
          return (
            <Disclosure
              key={category}
              variant="bordered"
              size="lg"
              icon={<Icon aria-hidden="true" className="text-muted-foreground" />}
              title={category}
              open={open}
              onOpenChange={(next) => setCategoryOpen(category, next)}
            >
              {/* Rendered only when open: a chart in a closed <details> would measure itself at zero size. */}
              {!open ? null : isBuffs && buffQuery.isPending ? (
                <LoadingState label="buff distributions" align="center" />
              ) : isBuffs && buffQuery.isError && !buffQuery.data ? (
                <ErrorState
                  title="Buff distributions did not load"
                  retrying={buffQuery.isFetching}
                  onRetry={() => void buffQuery.refetch()}
                />
              ) : (
                <div className="@container flex flex-col gap-3">
                  <div className="grid grid-cols-1 gap-3 @[18rem]:grid-cols-2 @[52rem]:grid-cols-4">
                    {metrics.map((def) => {
                      if (PREBASE_KEYS.has(def.key)) {
                        if (prebaseFailed) return null;
                        if (prebaseQuery.isPending) {
                          return (
                            <LoadingState
                              key={def.key}
                              variant="skeleton"
                              label={def.label}
                              className="h-full min-h-44"
                            />
                          );
                        }
                      }
                      return (
                        <PlayerMetricDistributionCard
                          key={def.key}
                          def={def}
                          values={valuesOf(def)}
                          onExpand={() => setSelectedIndex(metricsShown.indexOf(def))}
                        />
                      );
                    })}
                  </div>
                  {category === "Damage" && prebaseFailed && (
                    <ErrorState
                      title="Pre-base objective damage did not load"
                      retrying={prebaseQuery.isFetching}
                      onRetry={() => void prebaseQuery.refetch()}
                    />
                  )}
                </div>
              )}
            </Disclosure>
          );
        })}
      </StaleOverlay>

      <PlayerMetricDistributionDialog
        metric={selectedMetric}
        values={selectedMetric ? valuesOf(selectedMetric) : undefined}
        previousMetric={selectedIndex != null ? metricAt(selectedIndex - 1) : null}
        nextMetric={selectedIndex != null ? metricAt(selectedIndex + 1) : null}
        onClose={() => setSelectedIndex(null)}
        onPrev={() => step(-1)}
        onNext={() => step(1)}
      />
    </div>
  );
}
