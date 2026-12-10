import { Bar, BarChart, CartesianGrid, Line, LineChart, Scatter, ScatterChart, Tooltip, XAxis, YAxis } from "recharts";

import { ChartGradientLegend, ChartLegend, ChartLegendItem } from "~/components/patterns/charts/ChartLegend";
import { ChartReading, ChartReadings } from "~/components/patterns/charts/ChartReadings";
import { ChartEmpty } from "~/components/patterns/charts/ChartStates";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_ACTIVE_DOT,
  CHART_COLOR,
  CHART_CURSOR_BAND,
  CHART_CURSOR_LINE,
  CHART_GRID,
  CHART_MARGIN,
  CHART_MARGIN_POINTS,
  CHART_X_AXIS,
  CHART_X_AXIS_CATEGORY,
  CHART_X_LABEL,
  CHART_Y_AXIS,
  CHART_Y_LABEL,
  chartRampColor,
  chartRampCss,
  SERIES_COLORS,
} from "~/components/patterns/charts/theme";
import {
  HeatGrid,
  HeatGridBody,
  HeatGridCell,
  HeatGridColumn,
  HeatGridHead,
  HeatGridRow,
} from "~/components/patterns/data-table/HeatGrid";
import { NoValue } from "~/components/ui/no-value";
import { Stack } from "~/components/ui/stack";
import { Stat, StatGroup } from "~/components/ui/stat";
import { Text } from "~/components/ui/text";
import { TooltipCard, TooltipHeader, TooltipStat, TooltipStats } from "~/components/ui/tooltip";

import { heatGrid, histogram, pivotRows } from "./chart-data";
import { formatNumber, formatTick, formatValue, type ValueNames } from "./format";
import { numericValue, type ResultColumn, type ResultRow, valueText } from "./profile";
import type { ChartSpec } from "./recommend";

/** Most points a scatter plot draws; past it, an even sample, said so under the plot. */
const MAX_SCATTER_POINTS = 4000;

interface ChartProps {
  spec: ChartSpec;
  columns: readonly ResultColumn[];
  rows: readonly ResultRow[];
  names: ValueNames;
}

const col = (columns: readonly ResultColumn[], key: string | undefined) => columns.find((c) => c.key === key);

function LeftOut({ count, noun }: { count: number; noun: string }) {
  if (count <= 0) return null;
  return (
    <Text variant="caption" tone="muted">
      {count.toLocaleString("en-US")} more {noun} left out of the chart; the table lists every row.
    </Text>
  );
}

function SeriesLegend({ series }: { series: { key: string; label: string }[] }) {
  if (series.length < 2) return null;
  return (
    <ChartLegend label="Series">
      {series.map((s, i) => (
        <ChartLegendItem key={s.key} shape="square" color={SERIES_COLORS[i]}>
          {s.label}
        </ChartLegendItem>
      ))}
    </ChartLegend>
  );
}

/** A tooltip of every series at the point under the cursor. */
function PivotTooltip({
  title,
  series,
  payload,
  measure,
}: {
  title: string;
  series: { key: string; label: string }[];
  payload: Record<string, unknown> | undefined;
  measure: ResultColumn | undefined;
}) {
  if (!payload) return null;
  return (
    <ChartReadings title={title}>
      {series.map((s, i) => {
        const v = payload[s.key];
        return (
          <ChartReading key={s.key} label={s.label} color={SERIES_COLORS[i]}>
            {typeof v === "number" ? formatNumber(v, measure) : <NoValue />}
          </ChartReading>
        );
      })}
    </ChartReadings>
  );
}

function LineView({ spec, columns, rows, names }: ChartProps) {
  const data = pivotRows(rows, columns, spec, names);
  const xCol = col(columns, spec.x);
  const measure = col(columns, spec.y[0]);
  if (data.points.length === 0 || !xCol) return <ChartEmpty label="points" description="No row has a value on x." />;
  const xLabel = (v: unknown) => (data.numericX ? formatTick(Number(v), xCol) : String(v));
  return (
    <Stack gap={2}>
      <ChartSurface
        label={`${data.series.map((s) => s.label).join(", ")} by ${xCol.label}, line chart of ${data.points.length} points`}
        variant="flush"
        size="lg"
      >
        <LineChart data={data.points} margin={{ ...CHART_MARGIN, right: 16 }}>
          <CartesianGrid {...CHART_GRID} />
          <XAxis
            {...CHART_X_AXIS}
            dataKey="x"
            type={data.numericX ? "number" : "category"}
            {...(data.numericX
              ? {
                  domain: ["dataMin", "dataMax"] as const,
                  scale: xCol.type === "temporal" ? ("time" as const) : ("linear" as const),
                }
              : {})}
            tickFormatter={xLabel}
            minTickGap={24}
          />
          <YAxis {...CHART_Y_AXIS} tickFormatter={(v: number) => formatTick(v, measure)} />
          <Tooltip
            isAnimationActive={false}
            cursor={CHART_CURSOR_LINE}
            wrapperStyle={{ pointerEvents: "auto" }}
            content={({ active, payload, label }) =>
              active && payload?.length ? (
                <PivotTooltip
                  title={
                    data.numericX
                      ? formatValue(
                          xCol.type === "temporal" ? new Date(Number(label)).toISOString() : Number(label),
                          xCol,
                          names,
                        )
                      : String(label)
                  }
                  series={data.series}
                  payload={payload[0]?.payload as Record<string, unknown> | undefined}
                  measure={measure}
                />
              ) : null
            }
          />
          {data.series.map((s, i) => (
            <Line
              key={s.key}
              type="linear"
              dataKey={s.key}
              name={s.label}
              stroke={SERIES_COLORS[i]}
              strokeWidth={2}
              dot={data.points.length <= 60 ? { r: 2.5 } : false}
              activeDot={CHART_ACTIVE_DOT}
              isAnimationActive={false}
            />
          ))}
        </LineChart>
      </ChartSurface>
      <SeriesLegend series={data.series} />
      <LeftOut count={data.hidden} noun="series" />
    </Stack>
  );
}

function BarView({ spec, columns, rows, names }: ChartProps) {
  const xCol = col(columns, spec.x);
  const measure = col(columns, spec.y[0]);
  const ordered = !!xCol && (xCol.type === "temporal" || (xCol.type === "quantitative" && !xCol.identifier));
  const data = pivotRows(rows, columns, spec, names, { sortByValue: !ordered });
  if (data.points.length === 0 || !xCol) return <ChartEmpty label="bars" description="No row has a value on x." />;
  // Many or long category names read best down the side, one bar a row.
  const horizontal = !data.numericX && (data.points.length > 12 || xCol.maxLabelLength > 12);
  const label = (v: unknown) => (data.numericX ? formatTick(Number(v), xCol) : String(v));
  const tooltip = (
    <Tooltip
      isAnimationActive={false}
      cursor={CHART_CURSOR_BAND}
      wrapperStyle={{ pointerEvents: "auto" }}
      content={({ active, payload, label: l }) =>
        active && payload?.length ? (
          <PivotTooltip
            title={label(l)}
            series={data.series}
            payload={payload[0]?.payload as Record<string, unknown> | undefined}
            measure={measure}
          />
        ) : null
      }
    />
  );
  const bars = data.series.map((s, i) => (
    <Bar
      key={s.key}
      dataKey={s.key}
      name={s.label}
      fill={SERIES_COLORS[i]}
      radius={horizontal ? [0, 4, 4, 0] : [4, 4, 0, 0]}
      isAnimationActive={false}
    />
  ));
  const summary = `${data.series.map((s) => s.label).join(", ")} by ${xCol.label}, bar chart of ${data.points.length} ${horizontal ? "rows" : "bars"}`;
  return (
    <Stack gap={2}>
      {horizontal ? (
        // One row a bar, so the plot grows with the categories instead of squeezing them.
        <div
          style={{ height: `${(data.points.length * (data.series.length > 1 ? 1.75 : 1.375) + 2.5).toFixed(2)}rem` }}
        >
          <ChartSurface label={summary} variant="flush" size="fill">
            <BarChart data={data.points} layout="vertical" margin={{ ...CHART_MARGIN, right: 16 }}>
              <CartesianGrid {...CHART_GRID} vertical horizontal={false} />
              <XAxis {...CHART_X_AXIS} type="number" tickFormatter={(v: number) => formatTick(v, measure)} />
              <YAxis {...CHART_Y_AXIS} type="category" dataKey="x" interval={0} width={140} tickFormatter={label} />
              {tooltip}
              {bars}
            </BarChart>
          </ChartSurface>
        </div>
      ) : (
        <ChartSurface label={summary} variant="flush" size="lg">
          <BarChart data={data.points} margin={CHART_MARGIN}>
            <CartesianGrid {...CHART_GRID} />
            <XAxis
              {...(data.numericX ? CHART_X_AXIS : CHART_X_AXIS_CATEGORY)}
              dataKey="x"
              tickFormatter={label}
              {...(data.numericX ? { minTickGap: 24 } : {})}
            />
            <YAxis {...CHART_Y_AXIS} tickFormatter={(v: number) => formatTick(v, measure)} />
            {tooltip}
            {bars}
          </BarChart>
        </ChartSurface>
      )}
      <SeriesLegend series={data.series} />
      <LeftOut count={data.hidden} noun={spec.series ? "series or bars" : "bars"} />
    </Stack>
  );
}

function HistogramView({ spec, columns, rows }: ChartProps) {
  const xCol = col(columns, spec.x);
  if (!xCol) return <ChartEmpty label="values" />;
  const bins = histogram(rows, xCol, 24, (n) => formatTick(n, xCol));
  if (bins.length === 0) return <ChartEmpty label="values" description="Every value of this column is empty." />;
  return (
    <ChartSurface
      label={`Distribution of ${xCol.label} over ${rows.length} rows, ${bins.length} bins`}
      variant="flush"
      size="lg"
    >
      <BarChart data={bins} margin={{ ...CHART_MARGIN, bottom: 16 }} barCategoryGap={1}>
        <CartesianGrid {...CHART_GRID} />
        <XAxis
          {...CHART_X_AXIS}
          dataKey="label"
          minTickGap={16}
          label={{ ...CHART_X_LABEL, value: xCol.label, offset: -8 }}
        />
        <YAxis {...CHART_Y_AXIS} allowDecimals={false} label={{ ...CHART_Y_LABEL, value: "Rows" }} />
        <Tooltip
          isAnimationActive={false}
          cursor={CHART_CURSOR_BAND}
          content={({ active, payload }) => {
            const bin = active ? (payload?.[0]?.payload as (typeof bins)[number] | undefined) : undefined;
            if (!bin) return null;
            return (
              <TooltipCard>
                <TooltipHeader title={bin.label} />
                <TooltipStats>
                  <TooltipStat label="Rows" value={bin.count.toLocaleString("en-US")} />
                </TooltipStats>
              </TooltipCard>
            );
          }}
        />
        <Bar dataKey="count" name="Rows" fill={CHART_COLOR.primary} radius={[4, 4, 0, 0]} isAnimationActive={false} />
      </BarChart>
    </ChartSurface>
  );
}

function ScatterView({ spec, columns, rows, names }: ChartProps) {
  const xCol = col(columns, spec.x);
  const yCol = col(columns, spec.y[0]);
  const sCol = col(columns, spec.series);
  if (!xCol || !yCol) return <ChartEmpty label="points" />;
  const step = Math.max(1, Math.ceil(rows.length / MAX_SCATTER_POINTS));
  const sampled = step > 1 ? rows.filter((_, i) => i % step === 0) : rows;
  const groups = new Map<string, { label: string; points: { x: number; y: number; row: ResultRow }[] }>();
  for (const row of sampled) {
    const x = numericValue(row[xCol.key], xCol.type);
    const y = numericValue(row[yCol.key], yCol.type);
    if (x === null || y === null) continue;
    const k = sCol ? valueText(row[sCol.key]) || "∅" : "all";
    const group = groups.get(k) ?? {
      label: sCol ? formatValue(row[sCol.key], sCol, names) || "(empty)" : yCol.label,
      points: [],
    };
    group.points.push({ x, y, row });
    groups.set(k, group);
  }
  const series = [...groups.entries()]
    .sort((a, b) => b[1].points.length - a[1].points.length)
    .slice(0, SERIES_COLORS.length);
  const drawn = series.reduce((n, [, g]) => n + g.points.length, 0);
  if (drawn === 0) return <ChartEmpty label="points" description="No row has both values." />;
  return (
    <Stack gap={2}>
      <ChartSurface label={`${yCol.label} against ${xCol.label}, ${drawn} points`} variant="flush" size="lg">
        <ScatterChart margin={{ ...CHART_MARGIN_POINTS, bottom: 16 }}>
          <CartesianGrid {...CHART_GRID} vertical />
          <XAxis
            {...CHART_X_AXIS}
            type="number"
            dataKey="x"
            name={xCol.label}
            domain={["auto", "auto"]}
            {...(xCol.type === "temporal" ? { scale: "time" as const } : {})}
            tickFormatter={(v: number) => formatTick(v, xCol)}
            label={{ ...CHART_X_LABEL, value: xCol.label, offset: -8 }}
          />
          <YAxis
            {...CHART_Y_AXIS}
            type="number"
            dataKey="y"
            name={yCol.label}
            domain={["auto", "auto"]}
            tickFormatter={(v: number) => formatTick(v, yCol)}
            label={{ ...CHART_Y_LABEL, value: yCol.label }}
          />
          <Tooltip
            isAnimationActive={false}
            cursor={false}
            content={({ active, payload }) => {
              const p = active
                ? (payload?.[0]?.payload as { x: number; y: number; row: ResultRow } | undefined)
                : undefined;
              if (!p) return null;
              return (
                <TooltipCard>
                  {sCol && <TooltipHeader title={formatValue(p.row[sCol.key], sCol, names) || "(empty)"} />}
                  <TooltipStats>
                    <TooltipStat label={xCol.label} value={formatValue(p.row[xCol.key], xCol, names)} />
                    <TooltipStat label={yCol.label} value={formatValue(p.row[yCol.key], yCol, names)} />
                  </TooltipStats>
                </TooltipCard>
              );
            }}
          />
          {series.map(([k, g], i) => (
            <Scatter
              key={k}
              name={g.label}
              data={g.points}
              fill={SERIES_COLORS[i]}
              fillOpacity={0.7}
              isAnimationActive={false}
            />
          ))}
        </ScatterChart>
      </ChartSurface>
      {sCol && <SeriesLegend series={series.map(([k, g]) => ({ key: k, label: g.label }))} />}
      {step > 1 && (
        <Text variant="caption" tone="muted">
          Every {step}th row of {rows.length.toLocaleString("en-US")} is drawn.
        </Text>
      )}
    </Stack>
  );
}

function HeatmapView({ spec, columns, rows, names }: ChartProps) {
  const xCol = col(columns, spec.x);
  const yCol = col(columns, spec.series);
  const measure = col(columns, spec.y[0]);
  const data = heatGrid(rows, columns, spec, names);
  if (!xCol || !yCol || !measure || data.columns.length === 0)
    return <ChartEmpty label="cells" description="Choose two dimensions and a measure." />;
  const span = data.max - data.min;
  const color = (v: number | undefined) => {
    if (v === undefined) return undefined;
    const [r, g, b] = chartRampColor("sequential", span > 0 ? (v - data.min) / span : 1);
    // ds-allow raw-color: a heat cell's fill is read off the data through the chart ramp
    return `rgb(${r} ${g} ${b})`;
  };
  return (
    <Stack gap={2}>
      <div className="max-w-full overflow-x-auto">
        <HeatGrid
          label={`${measure.label} by ${yCol.label} and ${xCol.label}`}
          columns={data.columns.length}
          className="w-auto min-w-full"
        >
          <HeatGridHead corner={yCol.label} rowLabels="wide">
            {data.columns.map((c) => (
              <HeatGridColumn key={c.key} title={c.label}>
                {c.label}
              </HeatGridColumn>
            ))}
          </HeatGridHead>
          <HeatGridBody>
            {data.rows.map((r, ri) => (
              <HeatGridRow key={r.key} label={r.label}>
                {data.columns.map((c, ci) => {
                  const v = data.values.get(`${r.key}|${c.key}`);
                  const text = v === undefined ? "no value" : formatNumber(v, measure);
                  return (
                    <HeatGridCell
                      key={c.key}
                      index={ri * data.columns.length + ci}
                      label={`${r.label}, ${c.label}: ${text}`}
                      color={color(v)}
                      tooltip={`${r.label} · ${c.label}: ${text}`}
                    />
                  );
                })}
              </HeatGridRow>
            ))}
          </HeatGridBody>
        </HeatGrid>
      </div>
      <ChartGradientLegend
        stops={chartRampCss("sequential")}
        min={formatNumber(data.min, measure)}
        max={formatNumber(data.max, measure)}
        label={measure.label}
        labelDisplay="visible"
      />
      <LeftOut count={data.hidden} noun="rows or columns" />
    </Stack>
  );
}

function StatView({ spec, columns, rows, names }: ChartProps) {
  const row = rows[0] ?? {};
  const shown = spec.y.map((k) => col(columns, k)).filter((c): c is ResultColumn => !!c);
  return (
    <StatGroup size="sm" className="grid-cols-1 @sm:grid-cols-2 @3xl:grid-cols-4">
      {shown.map((c) => (
        <Stat key={c.key} label={c.label} value={formatValue(row[c.key], c, names) || <NoValue />} />
      ))}
    </StatGroup>
  );
}

/** The chart of `spec.kind` over the result. */
export function ResultChart(props: ChartProps) {
  switch (props.spec.kind) {
    case "line":
      return <LineView {...props} />;
    case "bar":
    case "grouped-bar":
      return <BarView {...props} />;
    case "histogram":
      return <HistogramView {...props} />;
    case "scatter":
      return <ScatterView {...props} />;
    case "heatmap":
      return <HeatmapView {...props} />;
    case "stat":
      return <StatView {...props} />;
    default:
      return null;
  }
}
