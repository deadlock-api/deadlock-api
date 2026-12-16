import { useQuery } from "@tanstack/react-query";
import type { AnalyticsApiPlayerPerformanceCurveRequest } from "deadlock_api_client";
import { useMemo, useState } from "react";
import { Area, CartesianGrid, ComposedChart, Line, LineChart, ReferenceArea, Tooltip, XAxis, YAxis } from "recharts";

import { formatSouls, formatSoulsCompact, SOUL_SOURCE_GROUPS } from "~/components/domain/match/soul-sources";
import { ChartCard } from "~/components/patterns/charts/ChartCard";
import { ChartDataTable } from "~/components/patterns/charts/ChartDataTable";
import { ChartLegend, ChartLegendItem } from "~/components/patterns/charts/ChartLegend";
import { ChartReading, ChartReadings } from "~/components/patterns/charts/ChartReadings";
import { ChartEmpty, ChartError, ChartLoading } from "~/components/patterns/charts/ChartStates";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_ACTIVE_DOT,
  CHART_COLOR,
  CHART_CURSOR_LINE,
  CHART_GRID,
  CHART_MARGIN_MARKED,
  CHART_SPREAD_BAND,
  CHART_TICK,
  CHART_X_AXIS,
  CHART_Y_AXIS,
  thinTicks,
} from "~/components/patterns/charts/theme";
import { PanelBody } from "~/components/patterns/panel/Panel";
import { NoValue } from "~/components/ui/no-value";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { Stat, StatGroup } from "~/components/ui/stat";
import { useDefaultPeriodLabel } from "~/hooks/useDefaultPeriodLabel";
import { niceTicks } from "~/lib/chart-axis";
import { formatPercent, formatRange, formatShare, formatSignedPercent } from "~/lib/format";
import {
  buildHeroSoulCurve,
  type HeroSoulPoint,
  rankSoulSources,
  selectHeroSoulCheckpoints,
} from "~/lib/hero-soul-curve";
import { cn } from "~/lib/utils";
import { playerPerformanceCurveQueryOptions } from "~/queries/player-performance-curve-query";

type Mode = "total" | "by-source";

/** Match stages matching the build flow boundaries (0–9m, 9–20m, 20–30m, 30m+), in minutes. */
const STAGE_BANDS = [
  { label: "Lane", x1: 0, x2: 9, fillOpacity: 0 },
  { label: "Mid", x1: 9, x2: 20, fillOpacity: 0.03 },
  { label: "Late", x1: 20, x2: 30, fillOpacity: 0.05 },
  { label: "30m+", x1: 30, x2: 45, fillOpacity: 0.07 },
] as const;

const MINUTE_TICKS = [0, 5, 10, 15, 20, 25, 30, 35, 40, 45] as const;

function formatPace(soulsPerMin: number): string {
  return `${Math.round(soulsPerMin).toLocaleString("en-US")}/min`;
}

/**
 * Average net worth (souls) at each match-clock snapshot for one hero, with ±1 std dev band, all-heroes comparison,
 * stage benchmark tiles (9m, 15m, 20m, 30m), and a toggle to break souls down by source.
 */
export function HeroSoulsByTime({
  heroId,
  heroName,
  request,
  rankRange,
  className,
}: {
  className?: string;
  heroId: number;
  heroName: string;
  request: Omit<AnalyticsApiPlayerPerformanceCurveRequest, "heroIds" | "resolution">;
  /** The request's rank range in words, such as "Phantom 1+". */
  rankRange: string;
}) {
  const period = useDefaultPeriodLabel();
  const [mode, setMode] = useState<Mode>("total");
  const [plotWidth, setPlotWidth] = useState(0);

  const heroQuery = useQuery(
    playerPerformanceCurveQueryOptions({
      ...request,
      heroIds: String(heroId),
      resolution: 0,
    }),
  );
  // All-heroes baseline for the same filters: degrades cleanly if slow or unavailable so the hero's own curve never blocks.
  const baselineQuery = useQuery({
    ...playerPerformanceCurveQueryOptions({
      ...request,
      resolution: 0,
    }),
    retry: false,
  });

  const points = useMemo(
    () => buildHeroSoulCurve(heroQuery.data, baselineQuery.data),
    [heroQuery.data, baselineQuery.data],
  );
  const checkpoints = useMemo(() => selectHeroSoulCheckpoints(points), [points]);
  const snapshots = useMemo(() => points.filter((point) => point.minute > 0), [points]);
  const hasBaseline = snapshots.some((point) => point.baseline != null);
  const lastMinute = points.at(-1)?.minute ?? 0;

  const xTicks = useMemo(() => {
    const raw = MINUTE_TICKS.filter((minute) => minute <= lastMinute);
    return thinTicks(raw, plotWidth, 44);
  }, [lastMinute, plotWidth]);

  const totalYTicks = useMemo(() => {
    const maxVal = Math.max(1000, ...points.map((point) => Math.max(point.high, point.baseline ?? 0)));
    return niceTicks(0, maxVal, 4);
  }, [points]);

  const sourceYTicks = useMemo(() => {
    const maxVal = Math.max(1000, ...points.flatMap((point) => Object.values(point.sources)));
    return niceTicks(0, maxVal, 4);
  }, [points]);

  const visibleBands = useMemo(
    () =>
      STAGE_BANDS.flatMap((band) => {
        if (band.x1 >= lastMinute) return [];
        const x2 = Math.min(band.x2, lastMinute);
        // Skip a tiny sliver at the right edge where the stage label would crowd its neighbour.
        if (x2 - band.x1 < 3) return [];
        return [{ ...band, x2 }];
      }),
    [lastMinute],
  );

  // Pick 20m (mid-game) for the plain-English takeaway, falling back to the latest available checkpoint.
  const summaryPoint =
    checkpoints.find((checkpoint) => checkpoint.minute === 20)?.point ?? checkpoints.at(-1)?.point ?? snapshots.at(-1);
  const topSources = useMemo(
    () =>
      summaryPoint
        ? rankSoulSources(summaryPoint)
            .filter((item) => item.share >= 0.05)
            .slice(0, 2)
        : [],
    [summaryPoint],
  );

  const footer = useMemo(() => {
    if (!summaryPoint) return undefined;
    const souls = formatSouls(summaryPoint.avg);
    if (!souls) return undefined;
    const comparison =
      summaryPoint.diffRatio != null && summaryPoint.baseline != null
        ? Math.abs(summaryPoint.diffRatio) < 0.02
          ? `, in line with the all-hero average (${formatSouls(summaryPoint.baseline)})`
          : summaryPoint.diffRatio > 0
            ? `, ${formatPercent(summaryPoint.diffRatio)} ahead of the all-hero average (${formatSouls(summaryPoint.baseline)})`
            : `, ${formatPercent(Math.abs(summaryPoint.diffRatio))} behind the all-hero average (${formatSouls(summaryPoint.baseline)})`
        : summaryPoint.soulsPerMin != null
          ? ` (${formatPace(summaryPoint.soulsPerMin)})`
          : "";
    const sourceLead =
      topSources.length >= 2
        ? `, led by ${topSources[0].group.label} (${formatShare(topSources[0].share)}) and ${topSources[1].group.label} (${formatShare(topSources[1].share)})`
        : topSources.length === 1
          ? `, led by ${topSources[0].group.label} (${formatShare(topSources[0].share)})`
          : "";
    return `At ${summaryPoint.minute} minutes, ${heroName} averages ${souls} souls${comparison}${sourceLead}.`;
  }, [heroName, summaryPoint, topSources]);

  const chartLabel = `${heroName} average souls by match time`;
  const plotSummary = summaryPoint
    ? `${heroName} average souls from match start to ${lastMinute} minutes. At ${summaryPoint.minute} minutes: ${formatSouls(summaryPoint.avg) ?? "no data"} souls${summaryPoint.baseline != null ? ` versus ${formatSouls(summaryPoint.baseline)} for all heroes` : ""}.`
    : chartLabel;

  const stageReferenceAreas = visibleBands.map((band) => (
    <ReferenceArea
      key={band.label}
      x1={band.x1}
      x2={band.x2}
      fill={CHART_COLOR.ink}
      fillOpacity={band.fillOpacity}
      stroke="none"
      label={{ value: band.label, position: "insideTop", offset: -16, ...CHART_TICK }}
    />
  ));

  const xAxis = (
    <XAxis
      {...CHART_X_AXIS}
      dataKey="minute"
      type="number"
      domain={[0, lastMinute]}
      ticks={xTicks}
      interval={0}
      tickFormatter={(minute: number) => `${minute}m`}
    />
  );

  return (
    <ChartCard
      className={className}
      title="Souls by Match Time"
      description={`${rankRange} · ${period}`}
      actions={
        <Segmented size="sm" width="hug" aria-label="Souls breakdown" value={mode} onValueChange={setMode}>
          <SegmentedItem value="total">Total</SegmentedItem>
          <SegmentedItem value="by-source">By Source</SegmentedItem>
        </Segmented>
      }
      footer={footer}
    >
      <PanelBody size="sm" className="@container flex flex-col gap-3">
        {heroQuery.isError && !heroQuery.data ? (
          <ChartError
            label="souls by match time"
            retrying={heroQuery.isFetching}
            onRetry={() => void heroQuery.refetch()}
          />
        ) : heroQuery.isPending ? (
          <ChartLoading label={chartLabel} size="lg" />
        ) : points.length === 0 ? (
          <ChartEmpty label="match-time soul snapshots" description="Not enough tracked matches yet." />
        ) : (
          <>
            {checkpoints.length > 0 && (
              <StatGroup variant="joined" size="sm" className="grid-cols-2 @xl:grid-cols-4">
                {checkpoints.map(({ minute, label, point }) => {
                  const typical = formatRange(formatSoulsCompact(point.low), formatSoulsCompact(point.high));
                  return (
                    <Stat
                      key={minute}
                      label={label}
                      value={formatSouls(point.avg)}
                      sub={
                        point.diffRatio != null
                          ? `${typical} · ${formatSignedPercent(point.diffRatio, 0)} vs avg`
                          : `${typical} typical`
                      }
                    />
                  );
                })}
              </StatGroup>
            )}

            {mode === "total" ? (
              <ChartSurface
                onResize={(width) => setPlotWidth(width)}
                label={plotSummary}
                announce="label"
                variant="flush"
                dataTable={
                  <ChartDataTable
                    caption={`${heroName} average souls by match minute`}
                    head={[
                      "Minute",
                      heroName,
                      "Typical range",
                      ...(hasBaseline ? ["All heroes", "vs All heroes"] : []),
                      "Avg pace",
                    ]}
                    rows={snapshots.map((point) => ({
                      key: point.minute,
                      cells: [
                        `${point.minute}m`,
                        formatSouls(point.avg),
                        formatRange(formatSouls(point.low) ?? "0", formatSouls(point.high) ?? "0"),
                        ...(hasBaseline
                          ? [
                              formatSouls(point.baseline),
                              point.diffRatio != null ? formatSignedPercent(point.diffRatio) : null,
                            ]
                          : []),
                        point.soulsPerMin != null ? formatPace(point.soulsPerMin) : null,
                      ],
                    }))}
                  />
                }
              >
                <ComposedChart data={points} margin={{ ...CHART_MARGIN_MARKED, right: 12 }} accessibilityLayer={false}>
                  {stageReferenceAreas}
                  <CartesianGrid {...CHART_GRID} />
                  {xAxis}
                  <YAxis
                    {...CHART_Y_AXIS}
                    domain={[totalYTicks[0], totalYTicks.at(-1) ?? 1]}
                    ticks={totalYTicks}
                    interval={0}
                    tickFormatter={(value: number) => formatSoulsCompact(value)}
                  />
                  <Tooltip
                    cursor={CHART_CURSOR_LINE}
                    isAnimationActive={false}
                    content={({ active, payload }) => {
                      const point = active ? (payload?.[0]?.payload as HeroSoulPoint | undefined) : undefined;
                      if (!point) return null;
                      return (
                        <ChartReadings
                          title={point.minute === 0 ? "Match start" : `At ${point.minute}m`}
                          label={`${heroName} souls at ${point.minute} minutes`}
                        >
                          <ChartReading label={heroName} color={CHART_COLOR.primary}>
                            {formatSouls(point.avg) ?? <NoValue />}
                          </ChartReading>
                          {point.minute > 0 && (
                            <ChartReading label="Typical (±1σ)">
                              {formatRange(formatSouls(point.low) ?? "0", formatSouls(point.high) ?? "0")}
                            </ChartReading>
                          )}
                          {point.baseline != null && (
                            <ChartReading label="All heroes" color={CHART_COLOR.reference}>
                              {formatSouls(point.baseline) ?? <NoValue />}
                            </ChartReading>
                          )}
                          {point.diffRatio != null && (
                            <ChartReading label="vs All heroes">{formatSignedPercent(point.diffRatio)}</ChartReading>
                          )}
                          {point.soulsPerMin != null && (
                            <ChartReading label="Avg pace">{formatPace(point.soulsPerMin)}</ChartReading>
                          )}
                          {point.stagePace != null && point.minute > 3 && (
                            <ChartReading label="Stage pace">{formatPace(point.stagePace)}</ChartReading>
                          )}
                        </ChartReadings>
                      );
                    }}
                  />
                  <Area type="monotone" dataKey="band" fill={CHART_COLOR.primary} {...CHART_SPREAD_BAND} />
                  {hasBaseline && (
                    <Line
                      type="monotone"
                      dataKey="baseline"
                      name="All heroes"
                      stroke={CHART_COLOR.reference}
                      strokeDasharray="4 4"
                      strokeWidth={1.5}
                      dot={false}
                      activeDot={false}
                      isAnimationActive={false}
                    />
                  )}
                  <Line
                    type="monotone"
                    dataKey="avg"
                    name={heroName}
                    stroke={CHART_COLOR.primary}
                    strokeWidth={2}
                    dot={{ r: 2.5, fill: CHART_COLOR.primary, strokeWidth: 0 }}
                    activeDot={CHART_ACTIVE_DOT}
                    isAnimationActive={false}
                  />
                </ComposedChart>
              </ChartSurface>
            ) : (
              <ChartSurface
                onResize={(width) => setPlotWidth(width)}
                label={`${heroName} average souls by source from match start to ${lastMinute} minutes`}
                announce="label"
                variant="flush"
                dataTable={
                  <ChartDataTable
                    caption={`${heroName} average souls by source and match minute`}
                    head={["Minute", ...SOUL_SOURCE_GROUPS.map((group) => group.label)]}
                    rows={snapshots.map((point) => ({
                      key: point.minute,
                      cells: [
                        `${point.minute}m`,
                        ...SOUL_SOURCE_GROUPS.map((group) => formatSouls(point.sources[group.key] ?? 0)),
                      ],
                    }))}
                  />
                }
              >
                <LineChart data={points} margin={{ ...CHART_MARGIN_MARKED, right: 12 }} accessibilityLayer={false}>
                  {stageReferenceAreas}
                  <CartesianGrid {...CHART_GRID} />
                  {xAxis}
                  <YAxis
                    {...CHART_Y_AXIS}
                    domain={[sourceYTicks[0], sourceYTicks.at(-1) ?? 1]}
                    ticks={sourceYTicks}
                    interval={0}
                    tickFormatter={(value: number) => formatSoulsCompact(value)}
                  />
                  <Tooltip
                    wrapperStyle={{ pointerEvents: "auto" }}
                    cursor={CHART_CURSOR_LINE}
                    isAnimationActive={false}
                    content={({ active, payload }) => {
                      const point = active ? (payload?.[0]?.payload as HeroSoulPoint | undefined) : undefined;
                      if (!point) return null;
                      return (
                        <ChartReadings
                          title={point.minute === 0 ? "Match start" : `At ${point.minute}m`}
                          valueLabel="Souls"
                          extraLabel={point.minute > 0 ? "Share" : undefined}
                          label={`${heroName} soul sources at ${point.minute} minutes`}
                        >
                          {rankSoulSources(point).map(({ group, souls, share }) => (
                            <ChartReading
                              key={group.key}
                              label={group.label}
                              color={group.color}
                              extra={point.minute > 0 ? formatShare(share) : undefined}
                            >
                              {formatSouls(souls) ?? <NoValue />}
                            </ChartReading>
                          ))}
                        </ChartReadings>
                      );
                    }}
                  />
                  {SOUL_SOURCE_GROUPS.map((group) => (
                    <Line
                      key={group.key}
                      type="monotone"
                      dataKey={(point: HeroSoulPoint) => point.sources[group.key] ?? 0}
                      name={group.label}
                      stroke={group.color}
                      strokeWidth={2}
                      dot={false}
                      activeDot={CHART_ACTIVE_DOT}
                      isAnimationActive={false}
                    />
                  ))}
                </LineChart>
              </ChartSurface>
            )}

            {/* Both keys share one cell and the hidden one keeps its room, so switching modes never moves the page. */}
            <div className="grid items-start *:col-start-1 *:row-start-1">
              <ChartLegend label="Souls curve key" className={cn("justify-center", mode !== "total" && "invisible")}>
                <ChartLegendItem color={CHART_COLOR.primary} shape="line">
                  {heroName} avg
                </ChartLegendItem>
                <ChartLegendItem color={CHART_COLOR.primary} shape="band">
                  ±1 std dev
                </ChartLegendItem>
                {(baselineQuery.data !== undefined || !baselineQuery.isError) && (
                  <ChartLegendItem
                    color={CHART_COLOR.reference}
                    shape="dashed"
                    state={hasBaseline ? "ready" : "pending"}
                  >
                    All heroes
                  </ChartLegendItem>
                )}
              </ChartLegend>
              <ChartLegend label="Soul sources" className={cn("justify-center", mode !== "by-source" && "invisible")}>
                {SOUL_SOURCE_GROUPS.map((group) => (
                  <ChartLegendItem key={group.key} color={group.color} shape="line">
                    {group.label}
                  </ChartLegendItem>
                ))}
              </ChartLegend>
            </div>
          </>
        )}
      </PanelBody>
    </ChartCard>
  );
}
