import { useChartWidth } from "recharts";

import { CHART_TICK } from "~/components/patterns/charts/theme";

interface RankTickTier {
  tier: number;
  name: string;
  image?: string;
}

/** Shrinks the badges on narrow charts so a dozen of them don't overlap; 60px covers the y axis and margins. */
function rankTickSize(chartWidth: number, tierCount: number): number {
  return chartWidth > 0 ? Math.max(18, Math.min(36, Math.floor((chartWidth - 60) / tierCount) - 4)) : 36;
}

/** The room `marks` need under the badges: the x axis' `height` when it has any. */
export const RANK_TIER_MARK_AXIS_HEIGHT = 44;

/**
 * X-axis tick for a chart keyed by rank tier: the tier's badge, or its name when there is no badge image. `marks`
 * underlines tiers in a color, for a tier that has to stand out also where its bar is empty; name it in the legend.
 */
// Law 6 does not apply: Recharts supplies the props and renders this itself, so it must not spread unknown props.
export function RankTierTick({
  x,
  y,
  payload,
  tiers,
  marks,
}: {
  x?: number;
  y?: number;
  payload?: { value: number };
  tiers: readonly RankTickTier[];
  /** The underline's color by tier. */
  marks?: Readonly<Record<number, string>>;
}) {
  const chartWidth = useChartWidth() ?? 0;
  const size = rankTickSize(chartWidth, tiers.length);
  const entry = tiers.find((t) => t.tier === payload?.value);
  if (x === undefined || y === undefined || !entry) return null;
  const mark = marks?.[entry.tier];
  const label = entry.image ? (
    <image href={entry.image} x={x - size / 2} y={y + 4} width={size} height={size}>
      <title>{entry.name}</title>
    </image>
  ) : (
    <text x={x} y={y + 16} textAnchor="middle" fontSize={CHART_TICK.fontSize} fill="currentColor">
      {entry.name}
    </text>
  );
  if (!mark) return label;
  return (
    <g>
      {label}
      <rect x={x - size / 2} y={y + (entry.image ? size + 6 : 22)} width={size} height={3} rx={1.5} fill={mark} />
    </g>
  );
}
