import { useId } from "react";
import { Area, AreaChart, ReferenceLine, Tooltip, XAxis, YAxis } from "recharts";

import { ChartSwatch } from "~/components/patterns/charts/ChartLegend";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_BASELINE,
  CHART_COLOR,
  CHART_CURSOR_LINE,
  CHART_INSTANCE_LINE,
  CHART_X_AXIS,
  CHART_Y_AXIS,
} from "~/components/patterns/charts/theme";
import { TooltipCard, TooltipHeader, TooltipStat, TooltipStats } from "~/components/ui/tooltip";
import type { LaneSoulPoint, MatchLanePoint } from "~/lib/team-builder/analysis";
import { compactNumber, deltaBarColor, deltaClass, formatCount } from "~/lib/team-builder/format";

/** Floor on the axis, so a 40-soul wobble is not drawn with the same drama as a 900-soul rout. */
const SOUL_FLOOR = 800;

const minuteLabel = (timeS: number) => `${Math.round(timeS / 60)}′`;

const signedSouls = (diff: number) => `${diff >= 0 ? "+" : ""}${formatCount(Math.round(diff))}`;

const axisSouls = (value: number) => (value === 0 ? "0" : `${value > 0 ? "+" : "−"}${compactNumber(Math.abs(value))}`);

/** Coloured by its own sign, which the gradient stroke cannot do for a mark this small. */
function SoulDot({ cx, cy, payload }: { cx?: number; cy?: number; payload?: LaneSoulPoint }) {
  if (cx === undefined || cy === undefined || !payload) return null;
  return <circle cx={cx} cy={cy} r={2.5} fill={deltaBarColor(payload.diff)} />;
}

const clamp01 = (value: number) => Math.max(0, Math.min(1, value));

/**
 * Where the even line falls inside a shape's own bounding box, as a fraction from its top.
 *
 * An SVG gradient resolves against the bounding box of the shape it paints, not against the chart's
 * axes, so a fixed 50% stop paints an all-positive series half red. The area's box runs
 * `min(dataMin, 0)`..`max(dataMax, 0)`; the stroke's box is the curve's own extent.
 */
const zeroOffset = (top: number, bottom: number) => (top <= bottom ? 1 : clamp01(top / (top - bottom)));

type CurveRow = LaneSoulPoint & { range: [number, number]; actual?: number };

/**
 * Expects at least two points; the caller shows its own empty state below that. `actual` is one match's own lead,
 * drawn over the average as `CHART_INSTANCE_LINE`, at the average's sample times only.
 */
export function LaneSoulCurve({ points, actual = [] }: { points: LaneSoulPoint[]; actual?: MatchLanePoint[] }) {
  const gradientId = useId();
  const actualAt = new Map(actual.map((p) => [p.timeS, p.diff]));
  const hasActual = points.some((p) => actualAt.has(p.timeS));
  const diffs = points.map((p) => p.diff);
  const dataMax = Math.max(...diffs);
  const dataMin = Math.min(...diffs);
  // The band, not just the line, has to fit: a domain fitted to the mean alone clips its own error. So does the
  // match's own line, which routinely runs well past the average.
  const extent = Math.max(
    ...points.map((p) => Math.max(Math.abs(p.lo), Math.abs(p.hi), Math.abs(actualAt.get(p.timeS) ?? 0))),
  );
  const bound = Math.max(SOUL_FLOOR, Math.ceil(extent / 100) * 100);
  const band: CurveRow[] = points.map((p) => ({ ...p, range: [p.lo, p.hi], actual: actualAt.get(p.timeS) }));
  const fillOffset = zeroOffset(Math.max(dataMax, 0), Math.min(dataMin, 0));
  const strokeOffset = zeroOffset(dataMax, dataMin);
  const fillId = `${gradientId}-fill`;
  const strokeId = `${gradientId}-stroke`;

  return (
    <ChartSurface
      label={[
        `Mean soul lead: ${points.map((p) => `${minuteLabel(p.timeS)} ${signedSouls(p.diff)}`).join(", ")}`,
        hasActual
          ? `. This match: ${band
              .flatMap((p) => (p.actual === undefined ? [] : [`${minuteLabel(p.timeS)} ${signedSouls(p.actual)}`]))
              .join(", ")}`
          : "",
      ].join("")}
      size="fill"
      variant="bare"
      className="min-h-18"
    >
      <AreaChart data={band} margin={{ top: 4, right: 4, bottom: 0, left: 4 }}>
        <defs>
          <linearGradient id={fillId} x1="0" y1="0" x2="0" y2="1">
            <stop offset={fillOffset} stopColor={CHART_COLOR.positive} stopOpacity={0.22} />
            <stop offset={fillOffset} stopColor={CHART_COLOR.negative} stopOpacity={0.22} />
          </linearGradient>
          <linearGradient id={strokeId} x1="0" y1="0" x2="0" y2="1">
            <stop offset={strokeOffset} stopColor={CHART_COLOR.positive} />
            <stop offset={strokeOffset} stopColor={CHART_COLOR.negative} />
          </linearGradient>
        </defs>

        <XAxis
          {...CHART_X_AXIS}
          dataKey="timeS"
          type="number"
          domain={[points[0].timeS, points[points.length - 1].timeS]}
          ticks={points.map((p) => p.timeS)}
          tickFormatter={minuteLabel}
          interval="preserveStartEnd"
          minTickGap={2}
        />
        <YAxis
          {...CHART_Y_AXIS}
          orientation="right"
          domain={[-bound, bound]}
          ticks={[-bound, 0, bound]}
          tickFormatter={axisSouls}
        />
        <ReferenceLine y={0} {...CHART_BASELINE} />

        {/* Drawn first so the mean and its dots sit on top of their own interval. */}
        <Area
          type="monotone"
          dataKey="range"
          fill={CHART_COLOR.fallback}
          fillOpacity={0.18}
          stroke={CHART_COLOR.fallback}
          strokeOpacity={0.35}
          strokeWidth={1}
          dot={false}
          activeDot={false}
          isAnimationActive={false}
          legendType="none"
        />
        <Area
          type="monotone"
          dataKey="diff"
          baseValue={0}
          fill={`url(#${fillId})`}
          stroke={`url(#${strokeId})`}
          strokeWidth={2}
          dot={<SoulDot />}
          activeDot={{ r: 4, strokeWidth: 0 }}
          isAnimationActive={false}
        />
        {hasActual && (
          <Area
            type="monotone"
            dataKey="actual"
            fill="none"
            {...CHART_INSTANCE_LINE}
            dot={{ r: 2, strokeWidth: 0, fill: CHART_COLOR.ink }}
            activeDot={{ r: 3, strokeWidth: 0 }}
            isAnimationActive={false}
          />
        )}

        <Tooltip
          cursor={CHART_CURSOR_LINE}
          content={({ active, payload }) => {
            if (!active || !payload?.length) return null;
            const point = payload[0].payload as CurveRow;
            const ahead = point.diff >= 0;
            // Beside the match's own line, "your duo ahead" alone could be read as that match.
            const meanLabel = hasActual
              ? `${ahead ? "Ahead" : "Behind"} on average`
              : ahead
                ? "Your duo ahead"
                : "Your duo behind";
            return (
              <TooltipCard>
                <TooltipHeader title={`${Math.round(point.timeS / 60)} minutes in`} />
                <TooltipStats>
                  <TooltipStat label={meanLabel} value={signedSouls(point.diff)} className={deltaClass(point.diff)} />
                  {point.actual !== undefined && (
                    <TooltipStat
                      label={
                        <span className="inline-flex items-center gap-1.5">
                          <ChartSwatch color={CHART_COLOR.ink} shape="dashed" size="sm" />
                          This match
                        </span>
                      }
                      value={signedSouls(point.actual)}
                      className={deltaClass(point.actual)}
                    />
                  )}
                  <TooltipStat label="95% confidence" value={`${signedSouls(point.lo)} … ${signedSouls(point.hi)}`} />
                </TooltipStats>
                {point.lo < 0 && point.hi > 0 && (
                  <div className="text-xs text-muted-foreground">Too close to call at this sample size</div>
                )}
              </TooltipCard>
            );
          }}
        />
      </AreaChart>
    </ChartSurface>
  );
}
