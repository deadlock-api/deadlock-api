import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { Fragment, useMemo } from "react";
import { Area, CartesianGrid, ComposedChart, Line, ReferenceLine, Tooltip, XAxis, YAxis } from "recharts";

import { ChartSwatch } from "~/components/patterns/charts/ChartLegend";
import { ChartEmpty, ChartError, ChartLoading } from "~/components/patterns/charts/ChartStates";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_BASELINE,
  CHART_COLOR,
  CHART_CURSOR_LINE,
  CHART_GRID,
  CHART_MARGIN,
  CHART_SPREAD_BAND,
  CHART_TICK,
  CHART_X_AXIS,
  CHART_X_LABEL,
  CHART_Y_AXIS,
  CHART_Y_LABEL,
} from "~/components/patterns/charts/theme";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { TooltipCard, TooltipHeader, TooltipStat, TooltipStats } from "~/components/ui/tooltip";
import { formatRange } from "~/lib/format";
import {
  formatPp,
  type ItemWpaRequest,
  WPA_GRADE_NAMES,
  type WpaTimingPoint,
  wpaTimingAxis,
  wpaTimingMinutes,
  wpaTimingSeries,
} from "~/lib/item-wpa";
import { itemWpaStatsQueryOptions } from "~/queries/item-wpa-query";

const LABEL = "win probability added by purchase time";

/**
 * The purchase analysis plot in WPA: each item's win probability added by the game time it was bought, in 10-minute
 * steps, its range as a faint band in the item's color around a line, and zero as the baseline.
 */
export function ItemWpaTimingPlot({
  itemIds,
  request,
  itemNames,
  seriesColor,
}: {
  itemIds: readonly number[];
  /** The filters as the WPA endpoint takes them, or why it cannot. */
  request: ItemWpaRequest;
  itemNames?: ReadonlyMap<number, string>;
  seriesColor: (index: number) => string;
}) {
  const ready = request.status === "ready";
  // Sorted, so picking the same items in another order hits the same cache entry.
  const ids = useMemo(() => [...itemIds].sort((a, b) => a - b).join(","), [itemIds]);
  const { data, isPending, isError, isFetching, isPlaceholderData, refetch } = useQuery({
    ...itemWpaStatsQueryOptions(ready ? { ...request.request, bucket: "game_time_min", itemIds: ids } : {}),
    enabled: ready && itemIds.length > 0,
    placeholderData: keepPreviousData,
  });

  const series = useMemo(() => wpaTimingSeries(data ?? [], itemIds), [data, itemIds]);
  const points = useMemo(() => [...series.values()].flat(), [series]);
  const yAxis = useMemo(() => wpaTimingAxis(points), [points]);
  const xAxis = useMemo(() => wpaTimingMinutes(points), [points]);

  if (request.status === "unavailable") {
    return <ChartEmpty label={LABEL} size="lg" title={request.reason} description="Switch the metric to win rate." />;
  }
  if (isError && !data) {
    return (
      <div className="p-2">
        <ChartError label={LABEL} retrying={isFetching} onRetry={() => void refetch()} />
      </div>
    );
  }
  if (isPending) {
    return (
      <div className="p-2">
        <ChartLoading label={LABEL} size="lg" />
      </div>
    );
  }
  if (points.length === 0) {
    return <ChartEmpty label={LABEL} size="lg" description="Try a wider date range or a lower minimum of matches." />;
  }

  return (
    <StaleOverlay active={isPlaceholderData} label={LABEL}>
      <ChartSurface label={`Item ${LABEL} chart`} size="lg" variant="flush">
        <ComposedChart margin={{ ...CHART_MARGIN, right: 16 }}>
          <CartesianGrid {...CHART_GRID} />
          <XAxis
            {...CHART_X_AXIS}
            dataKey="minute"
            type="number"
            domain={xAxis.domain}
            ticks={xAxis.ticks}
            interval={0}
            label={{ ...CHART_X_LABEL, ...CHART_TICK, value: "Minutes" }}
          />
          <YAxis
            {...CHART_Y_AXIS}
            domain={yAxis.domain}
            ticks={yAxis.ticks}
            interval={0}
            label={{ ...CHART_Y_LABEL, ...CHART_TICK, value: "WPA (pp)" }}
            tickFormatter={(v: number) => `${v > 0 ? "+" : ""}${v}`}
          />
          <ReferenceLine y={0} {...CHART_BASELINE} />
          {itemIds.map((itemId, index) => (
            <Area
              key={`range-${itemId}`}
              data={series.get(itemId) ?? []}
              dataKey="range"
              type="monotone"
              fill={seriesColor(index)}
              tooltipType="none"
              {...CHART_SPREAD_BAND}
            />
          ))}
          <Tooltip
            cursor={CHART_CURSOR_LINE}
            content={({ active, payload }) => {
              const entries = payload?.filter((entry) => entry.dataKey === "wpa") ?? [];
              if (!active || entries.length === 0) return null;
              return (
                <TooltipCard>
                  {entries.map((entry) => {
                    const point = entry.payload as WpaTimingPoint;
                    return (
                      <Fragment key={`${entry.name} ${point.start}`}>
                        <TooltipHeader
                          leading={<ChartSwatch shape="line" color={entry.color ?? CHART_COLOR.neutral} />}
                          title={entry.name}
                          subtitle={`Bought at minute ${formatRange(String(point.start), String(point.end))}`}
                        />
                        <TooltipStats>
                          <TooltipStat label="WPA" value={formatPp(point.wpa)} />
                          <TooltipStat
                            label="Range"
                            value={`${formatPp(point.range[0])} to ${formatPp(point.range[1])}`}
                          />
                          <TooltipStat label="Verdict" value={WPA_GRADE_NAMES[point.row.grade]} />
                          <TooltipStat label="Purchases" value={point.row.purchases.toLocaleString("en-US")} />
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
              data={series.get(itemId) ?? []}
              dataKey="wpa"
              type="monotone"
              stroke={seriesColor(index)}
              dot={{ r: 3, fill: seriesColor(index), strokeWidth: 0 }}
              activeDot={{ r: 5 }}
              strokeWidth={2}
              name={itemNames?.get(itemId) ?? `Item ${itemId}`}
            />
          ))}
        </ComposedChart>
      </ChartSurface>
    </StaleOverlay>
  );
}
