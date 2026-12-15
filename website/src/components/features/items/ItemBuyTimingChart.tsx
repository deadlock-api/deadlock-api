import { keepPreviousData, useQuery } from "@tanstack/react-query";
import type { AnalyticsApiItemStatsRequest } from "deadlock_api_client";
import { parseAsBoolean, parseAsStringLiteral, useQueryState } from "nuqs";
import { Fragment, useMemo, useState } from "react";
import { CartesianGrid, Line, LineChart, Tooltip, XAxis, YAxis } from "recharts";

import type { PurchaseMetric } from "~/components/features/items/ItemPurchaseMetricFilter";
import { ItemWpaTimingPlot } from "~/components/features/items/ItemWpaTimingPlot";
import { ChartCard } from "~/components/patterns/charts/ChartCard";
import { ChartLegend, ChartLegendItem, ChartSwatch } from "~/components/patterns/charts/ChartLegend";
import { ChartLoading } from "~/components/patterns/charts/ChartStates";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_COLOR,
  CHART_CURSOR_LINE,
  CHART_GRID,
  CHART_MARGIN,
  CHART_TICK,
  CHART_X_AXIS,
  CHART_X_LABEL,
  CHART_Y_AXIS,
  CHART_Y_LABEL,
  SERIES_COLORS,
} from "~/components/patterns/charts/theme";
import { PanelBody } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { Field } from "~/components/ui/field";
import { NoValue } from "~/components/ui/no-value";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { Separator } from "~/components/ui/separator";
import { Inline } from "~/components/ui/stack";
import { SwitchField } from "~/components/ui/switch-field";
import { TooltipCard, TooltipHeader, TooltipProvider, TooltipStat, TooltipStats } from "~/components/ui/tooltip";
import { sampleFloor } from "~/lib/account-filter";
import { formatRange } from "~/lib/format";
import { hasSoulEconomy } from "~/lib/game-mode";
import { itemWpaRequest, WPA_MAX_WINDOW_DAYS } from "~/lib/item-wpa";
import { wilsonScoreInterval } from "~/lib/wilson";
import { itemUpgradesQueryOptions } from "~/queries/asset-queries";
import { itemStatsQueryOptions } from "~/queries/item-stats-query";

const VIEW_OPTIONS = [
  { value: "net_worth_by_1000", label: "Net Worth" },
  { value: "game_time_min", label: "Time" },
  { value: "game_time_normalized_percentage", label: "Time (Relative)" },
] as const;

type BucketType = Exclude<AnalyticsApiItemStatsRequest["bucket"], undefined>;
type ChartData = Record<string, ChartPoint[]>;

const MIN_AVG_THRESHOLD = 0.1; // 10 %
const BUCKET_INCREMENTS = [1000, 2000, 3000, 5000, 7000, 10000] as const;

interface ChartPoint {
  displayBucket: number;
  bucketStart: number;
  bucketEnd: number;
  winrate: number | null;
  trueWinrate: number | null;
  matches: number;
}

/** The start of the interval of this width that holds the bucket (a bucket of `null` counts as 0). */
function intervalStart(bucket: number | null, increment: number): number {
  return Math.floor((bucket ?? 0) / increment) * increment;
}

/** The matches per interval of this width, over the intervals that have any rows. */
function computeAverageMatchCount(itemData: { bucket: number | null; matches: number }[], increment: number): number {
  const intervals = new Set(itemData.map((point) => intervalStart(point.bucket, increment)));
  const totalMatches = itemData.reduce((sum, point) => sum + point.matches, 0);
  return totalMatches / intervals.size;
}

const BUCKET_CONFIG = {
  game_time_min: {
    label: "Minutes",
    formatter: (v: number) => `${Math.round(v)}`,
    tooltipPrefix: "Minute",
    tickCount: 12,
  },
  net_worth_by_1000: {
    label: "Net Worth",
    formatter: (v: number) => `${Math.round(v / 1000)}K`,
    tooltipPrefix: "Net Worth",
    tickCount: 10,
  },
  game_time_normalized_percentage: {
    // Buckets are a share of the match length (0-100%), not minutes.
    label: "Match Progress",
    formatter: (v: number) => `${Math.round(v)}%`,
    tooltipPrefix: "Match progress",
    tickCount: 10,
  },
} as const satisfies Partial<Record<BucketType, unknown>>;

function buildChartData({
  data,
  itemIds,
  bucketType,
  useWilsonInterval,
  minAvgThreshold,
  rowTotalMatches,
  mergedMinMatches,
}: {
  data?: Array<{ item_id: number; bucket: number | null; matches: number; wins: number }>;
  itemIds: number[];
  bucketType: keyof typeof BUCKET_CONFIG;
  useWilsonInterval: boolean;
  minAvgThreshold: number;
  rowTotalMatches?: number;
  /** Merged intervals with fewer matches are left out. */
  mergedMinMatches?: number;
}): ChartData {
  const result: Record<string, ChartPoint[]> = {};

  for (const itemId of itemIds) {
    const itemData = data?.filter((d) => d.item_id === itemId) ?? [];
    if (itemData.length === 0) continue;

    const bucketIncrements =
      bucketType === "net_worth_by_1000" ? BUCKET_INCREMENTS : BUCKET_INCREMENTS.map((inc) => inc / 1000);

    let increment = rowTotalMatches ? bucketIncrements[bucketIncrements.length - 1] : bucketIncrements[0];
    if (rowTotalMatches) {
      // Sized on the buckets that pass the floor by themselves: the many thin tail buckets would make every width look
      // sparse and pick a coarser one.
      const sizingData =
        mergedMinMatches == null ? itemData : itemData.filter((point) => point.matches >= mergedMinMatches);
      for (const inc of bucketIncrements) {
        const avgMatches = computeAverageMatchCount(sizingData, inc);
        const avgPercent = avgMatches / rowTotalMatches;
        if (avgPercent >= minAvgThreshold) {
          increment = inc;
          break;
        }
      }
    }

    const groups = new Map<number, { matches: number; wins: number }>();
    for (const point of itemData) {
      const key = intervalStart(point.bucket, increment);
      const group = groups.get(key) || { matches: 0, wins: 0 };
      group.matches += point.matches;
      group.wins += point.wins;
      groups.set(key, group);
    }

    const keys = Array.from(groups.keys()).sort((a, b) => a - b);
    const points: ChartPoint[] = [];

    for (const key of keys) {
      const group = groups.get(key);
      if (!group || (mergedMinMatches != null && group.matches < mergedMinMatches)) continue;

      const bucketStart = key;
      const bucketEnd = key + increment;
      const displayBucket = key + increment / 2;

      if (!group.matches) {
        points.push({
          displayBucket,
          bucketStart,
          bucketEnd,
          winrate: null,
          trueWinrate: null,
          matches: 0,
        });
        continue;
      }

      const trueWR = (group.wins / group.matches) * 100;
      const wilson = Math.max(0, wilsonScoreInterval(group.wins, group.matches)[0]) * 100;
      points.push({
        displayBucket,
        bucketStart,
        bucketEnd,
        winrate: useWilsonInterval ? wilson : trueWR,
        trueWinrate: trueWR,
        matches: group.matches,
      });
    }

    result[String(itemId)] = points;
  }

  return result;
}

/** The matches a merged point of an item table row's chart needs, scaled with the row. */
function rowPointMinMatches(rowTotalMatches: number) {
  if (rowTotalMatches > 500) return 20;
  if (rowTotalMatches > 250) return 10;
  return 2;
}

interface ItemBuyTimingChartProps {
  itemIds: number[];
  baseQueryOptions: Omit<AnalyticsApiItemStatsRequest, "bucket">;
  rowTotalMatches?: number;
  /** The control that picks `itemIds`, at the end of the chart's header. */
  itemPicker?: React.ReactNode;
  /**
   * What the y axis shows: the win rate (by net worth, time or relative time), or the win probability added, which the
   * API measures by game time alone.
   */
  metric?: PurchaseMetric;
}

export function ItemBuyTimingChart({
  itemIds,
  baseQueryOptions,
  rowTotalMatches,
  itemPicker,
  metric = "winrate",
}: ItemBuyTimingChartProps) {
  const wpa = metric === "wpa";
  // In the URL like the page's filters, so a reload or a shared link keeps the chart as it was set.
  const [showFineGrainedIntervals, setShowFineGrainedIntervals] = useQueryState(
    "buy_fine",
    parseAsBoolean.withDefault(false),
  );
  const [useWilsonInterval, setUseWilsonInterval] = useQueryState("buy_wilson", parseAsBoolean.withDefault(true));
  const [chosenBucketType, setBucketType] = useQueryState(
    "buy_bucket",
    parseAsStringLiteral(Object.keys(BUCKET_CONFIG) as (keyof typeof BUCKET_CONFIG)[]).withDefault("net_worth_by_1000"),
  );
  // Street Brawl hands out fixed souls per round, so net worth at purchase says nothing there: it views by time, and the
  // URL keeps the choice for when the mode changes back.
  const showEconomy = hasSoulEconomy(baseQueryOptions.gameMode);
  const bucketType = showEconomy || chosenBucketType !== "net_worth_by_1000" ? chosenBucketType : "game_time_min";
  const viewOptions = showEconomy
    ? VIEW_OPTIONS
    : VIEW_OPTIONS.filter((option) => option.value !== "net_worth_by_1000");

  const baseMinAvgThreshold = rowTotalMatches && rowTotalMatches > 200 ? MIN_AVG_THRESHOLD : MIN_AVG_THRESHOLD * 1.5;
  const minAvgThreshold = showFineGrainedIntervals ? baseMinAvgThreshold / 2 : baseMinAvgThreshold;
  // A table row's chart merges the fine buckets into wider intervals, so its floor applies to the merged points: on the
  // fine buckets it dropped whole tail intervals that together had enough matches. Elsewhere each bucket is a point and
  // takes the page's Min Matches.
  // A patron's own matches keep every point they have.
  const { accountIds } = baseQueryOptions;
  const mergedMinMatches = rowTotalMatches ? sampleFloor(rowPointMinMatches(rowTotalMatches), accountIds) : undefined;
  const minMatches = rowTotalMatches ? sampleFloor(2, accountIds) : (baseQueryOptions.minMatches ?? 2);

  const { data: itemsData } = useQuery(itemUpgradesQueryOptions);
  const itemNameMap = useMemo(
    () => (itemsData ? new Map(itemsData.map((item) => [item.id, item.name])) : undefined),
    [itemsData],
  );

  const queryOptions = useMemo(
    () => ({ ...baseQueryOptions, bucket: bucketType, minMatches }),
    [baseQueryOptions, bucketType, minMatches],
  );

  // Another view keeps the last chart on screen, washed out, until its answer lands: the legend and plot no longer give
  // way to a spinner. The chart is drawn from the view its data answers, not the one just picked.
  const {
    data: fresh,
    isLoading,
    isPlaceholderData,
  } = useQuery({ ...itemStatsQueryOptions(queryOptions), placeholderData: keepPreviousData, enabled: !wpa });

  // The same filters as the WPA endpoint takes them; the enemy filter is not among them (the page hides it in WPA).
  const wpaRequest = useMemo(
    () =>
      itemWpaRequest({
        minUnixTimestamp: baseQueryOptions.minUnixTimestamp ?? 0,
        maxUnixTimestamp: baseQueryOptions.maxUnixTimestamp ?? undefined,
        minAverageBadge: baseQueryOptions.minAverageBadge ?? undefined,
        maxAverageBadge: baseQueryOptions.maxAverageBadge ?? undefined,
        heroId: baseQueryOptions.heroId,
        minPurchases: baseQueryOptions.minMatches,
        minBoughtAtS: baseQueryOptions.minBoughtAtS ?? undefined,
        maxBoughtAtS: baseQueryOptions.maxBoughtAtS ?? undefined,
        gameMode: baseQueryOptions.gameMode,
        matchMode: baseQueryOptions.matchMode,
      }),
    [baseQueryOptions],
  );
  const [shown, setShown] = useState({ data: fresh, bucketType });
  if (!isPlaceholderData && (fresh !== shown.data || bucketType !== shown.bucketType)) {
    setShown({ data: fresh, bucketType });
  }
  const { data } = shown;

  const chartData: ChartData = useMemo(
    () =>
      buildChartData({
        data,
        itemIds,
        bucketType: shown.bucketType,
        useWilsonInterval,
        minAvgThreshold,
        rowTotalMatches,
        mergedMinMatches,
      }),
    [data, itemIds, shown.bucketType, useWilsonInterval, minAvgThreshold, rowTotalMatches, mergedMinMatches],
  );

  const config = BUCKET_CONFIG[shown.bucketType];

  const dataRange = useMemo<[number, number]>(() => {
    const allPoints = Object.values(chartData).flat();
    const valid = allPoints.filter((d) => d.winrate !== null);
    if (!valid.length) return [0, 1];
    const min = Math.min(...valid.map((d) => d.displayBucket));
    const max = Math.max(...valid.map((d) => d.displayBucket));
    const adjustmentFactor = shown.bucketType === "net_worth_by_1000" ? 1000 : 1;
    return [Math.max(0, min - adjustmentFactor), max + adjustmentFactor];
  }, [chartData, shown.bucketType]);

  // The win rate axis on whole steps (every 10 points, or 5 over a narrow range) with room above and below the data,
  // so its top tick is not an odd "77%".
  const yAxis = useMemo(() => {
    const rates = Object.values(chartData)
      .flat()
      .flatMap((d) => (d.winrate === null ? [] : [d.winrate]));
    if (rates.length === 0) return { domain: [0, 100] as [number, number], ticks: undefined };
    const lo = Math.max(0, Math.floor((Math.min(...rates) - 5) / 10) * 10);
    const hi = Math.min(100, Math.ceil((Math.max(...rates) + 5) / 10) * 10);
    const step = hi - lo > 50 ? 10 : 5;
    const ticks = Array.from({ length: Math.floor((hi - lo) / step) + 1 }, (_, i) => lo + i * step);
    return { domain: [lo, hi] as [number, number], ticks };
  }, [chartData]);

  const hasValidData =
    !isLoading &&
    Object.values(chartData)
      .flat()
      .some((d) => d.winrate !== null && d.matches > 0);

  const purchaseAxis = {
    game_time_min: "purchase time",
    game_time_normalized_percentage: "purchase time relative to match length",
    net_worth_by_1000: "net worth at purchase",
  }[shown.bucketType];
  const seriesColor = (index: number) => SERIES_COLORS[index] ?? CHART_COLOR.neutral;

  return (
    <TooltipProvider>
      <ChartCard
        title="Purchase Analysis"
        description={
          wpa
            ? `Win probability added by purchase time${wpaRequest.status === "ready" && wpaRequest.clamped ? ` · last ${WPA_MAX_WINDOW_DAYS} days` : ""}`
            : undefined
        }
        footer={
          wpa &&
          "How much more often the buyer's team won than with other items bought in the same situation (tier, hero, game " +
            "time, win chance). The band is the range of each value; steps with a range wider than ±5 pp are left out."
        }
        actions={itemPicker}
        className="w-full"
      >
        {/* WPA comes by game time alone and has no conservative estimate: none of these controls apply to it. */}
        {!wpa && (
          <>
            <PanelBody size="sm">
              <Inline className="gap-x-4 gap-y-2">
                {/* The choices wrap under their label where the card is narrower than the row. */}
                <Field label="View by" orientation="horizontal" className="flex-wrap">
                  <Segmented value={bucketType} onValueChange={setBucketType} width="hug">
                    {viewOptions.map((option) => (
                      <SegmentedItem key={option.value} value={option.value}>
                        {option.label}
                      </SegmentedItem>
                    ))}
                  </Segmented>
                </Field>
                <SwitchField
                  size="sm"
                  checked={useWilsonInterval}
                  onCheckedChange={setUseWilsonInterval}
                  className="items-center"
                  label="Conservative win rate"
                />
                {rowTotalMatches != null && rowTotalMatches > 0 && (
                  <SwitchField
                    size="sm"
                    checked={showFineGrainedIntervals}
                    onCheckedChange={setShowFineGrainedIntervals}
                    className="items-center"
                    label="Show fine grained intervals"
                  />
                )}
              </Inline>
            </PanelBody>
            <Separator />
          </>
        )}
        {/* Nothing picked needs no data: the server, which never fetches it here, shows the same prompt. */}
        {/* The legend names the picked items whatever the chart's state, so it stays put while the chart loads. */}
        {itemIds.length > 0 && (
          <ChartLegend className="px-3 pt-2">
            {itemIds.map((itemId, index) => (
              <ChartLegendItem key={itemId} color={seriesColor(index)} shape="line">
                {itemNameMap?.get(itemId) ?? `Item ${itemId}`}
              </ChartLegendItem>
            ))}
          </ChartLegend>
        )}
        <div>
          {itemIds.length === 0 ? (
            <EmptyState variant="plain" title="Pick one or more items" />
          ) : wpa ? (
            <ItemWpaTimingPlot
              itemIds={itemIds}
              request={wpaRequest}
              itemNames={itemNameMap}
              seriesColor={seriesColor}
            />
          ) : isLoading ? (
            <div className="p-2">
              <ChartLoading label="purchase analysis" size="lg" />
            </div>
          ) : !hasValidData ? (
            <EmptyState variant="plain" title="No data available" />
          ) : (
            <StaleOverlay active={isPlaceholderData} label="purchase analysis">
              <ChartSurface label={`Item win rate by ${purchaseAxis} chart`} size="lg" variant="flush">
                <LineChart margin={{ ...CHART_MARGIN, right: 16 }}>
                  <CartesianGrid {...CHART_GRID} />
                  <XAxis
                    {...CHART_X_AXIS}
                    dataKey="displayBucket"
                    domain={dataRange}
                    type="number"
                    tickCount={config.tickCount}
                    tickFormatter={config.formatter}
                    label={{ ...CHART_X_LABEL, ...CHART_TICK, value: config.label }}
                  />
                  <YAxis
                    {...CHART_Y_AXIS}
                    domain={yAxis.domain}
                    ticks={yAxis.ticks}
                    label={{ ...CHART_Y_LABEL, ...CHART_TICK, value: "Win Rate (%)" }}
                    tickFormatter={(v) => `${v?.toFixed(0)}%`}
                  />
                  <Tooltip
                    cursor={CHART_CURSOR_LINE}
                    content={({ active, payload }) => {
                      if (!active || !payload?.length) return null;
                      return (
                        <TooltipCard>
                          {payload.map((entry) => {
                            const d = entry.payload as ChartPoint;
                            return (
                              <Fragment key={`${entry.name} ${d.bucketStart}-${d.bucketEnd}`}>
                                <TooltipHeader
                                  leading={<ChartSwatch shape="line" color={entry.color ?? CHART_COLOR.neutral} />}
                                  title={entry.name}
                                  subtitle={`${config.tooltipPrefix} ${formatRange(config.formatter(d.bucketStart), config.formatter(d.bucketEnd))}`}
                                />
                                <TooltipStats>
                                  <TooltipStat
                                    label={useWilsonInterval ? "Conservative Estimate" : "True Win Rate"}
                                    value={
                                      d.winrate === null ? <NoValue label="No matches" /> : `${d.winrate.toFixed(1)}%`
                                    }
                                  />
                                  {useWilsonInterval && (
                                    <TooltipStat
                                      label="True Win Rate"
                                      value={
                                        d.trueWinrate === null ? (
                                          <NoValue label="No matches" />
                                        ) : (
                                          `${d.trueWinrate.toFixed(1)}%`
                                        )
                                      }
                                    />
                                  )}
                                  <TooltipStat label="Matches" value={d.matches.toLocaleString("en-US")} />
                                </TooltipStats>
                              </Fragment>
                            );
                          })}
                        </TooltipCard>
                      );
                    }}
                  />
                  {itemIds.map((itemId, index) => (
                    <Line
                      key={itemId}
                      dataKey="winrate"
                      data={chartData[itemId] ?? []}
                      type="monotone"
                      stroke={seriesColor(index)}
                      dot={{ r: 3, fill: seriesColor(index), strokeWidth: 0 }}
                      activeDot={{ r: 5 }}
                      strokeWidth={2}
                      name={itemNameMap?.get(itemId)}
                    />
                  ))}
                </LineChart>
              </ChartSurface>
            </StaleOverlay>
          )}
        </div>
      </ChartCard>
    </TooltipProvider>
  );
}
