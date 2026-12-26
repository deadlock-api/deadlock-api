import { ChartLegend, ChartLegendItem, ChartLegendToggle } from "~/components/patterns/charts/ChartLegend";
import { ChartReading, ChartReadings } from "~/components/patterns/charts/ChartReadings";
import { ChartEmpty, ChartLoading } from "~/components/patterns/charts/ChartStates";
import { RadarChart, RadarSeries } from "~/components/patterns/charts/RadarChart";
import { CHART_COLOR } from "~/components/patterns/charts/theme";
import { useSeriesHighlight } from "~/components/patterns/charts/useSeriesHighlight";
import { Panel, PanelBody, PanelHeader } from "~/components/patterns/panel/Panel";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { NoValue } from "~/components/ui/no-value";
import { Skeleton } from "~/components/ui/skeleton";
import { Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import type { GameMode } from "~/lib/game-mode";
import type { MetricDistribution } from "~/lib/metric-distribution";
import { rankShareLabel } from "~/lib/player-compare";
import { formatPlayerMetricValue, PLAYER_METRICS } from "~/lib/player-metrics";
import {
  PLAYSTYLE_AXES,
  type Playstyle,
  playstyleLabel,
  playstyleAxesFor,
  type PlaystylePercentiles,
  playstylePercentiles,
} from "~/lib/playstyle";
import type { Color } from "~/types/general";

import type { CompareMetrics } from "./useCompareMetrics";

/** One player on the radar: whose shape it is and in which color. */
export interface PlaystylePlayer {
  accountId: number;
  name: string;
  color: Color;
}

/** The radar beside its legend (under it when narrow), filling the panel's height. */
const PLOT_AND_LEGEND =
  "grid min-h-0 flex-1 grid-cols-1 items-center gap-3 @sm:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]";

interface RadarPlayer {
  player: PlaystylePlayer;
  /** The series key on each row. */
  key: `p${number}`;
  percentiles: PlaystylePercentiles;
  playstyle: Playstyle | null;
  /** The player's own averages, for the tooltip. */
  own: Record<string, MetricDistribution>;
}

interface AxisRow {
  axis: string;
  metricKey: string;
  [player: `p${number}`]: number | undefined;
}

const axisLabel = (axis: string) => PLAYSTYLE_AXES.find((def) => def.axis === axis)?.label ?? axis;
const metricOf = (key: string) => PLAYER_METRICS.find((metric) => metric.key === key);

/** "Farmer · Top 8% in Farming": the label and the rank that earned it. */
function playstyleLine({ playstyle, percentiles }: RadarPlayer): string | null {
  if (!playstyle) return null;
  const [strength] = playstyle.strengths;
  if (!strength) return playstyle.label;
  return `${playstyle.label} · ${rankShareLabel(percentiles[strength] ?? 50)} in ${axisLabel(strength)}`;
}

/** The hover card of one axis: every player's rank on it, and the average behind it. */
function AxisReadings({ entry, players }: { entry?: AxisRow; players: RadarPlayer[] }) {
  if (!entry) return null;
  const metric = metricOf(entry.metricKey);
  return (
    <ChartReadings title={`${entry.axis} · ${metric?.label ?? entry.metricKey}`} extraLabel="Avg" size="sm">
      {players.map(({ player, key, own }) => {
        const value = entry[key];
        return (
          <ChartReading
            key={player.accountId}
            label={player.name}
            color={player.color}
            extra={metric ? formatPlayerMetricValue(own[entry.metricKey]?.avg, metric.format) : undefined}
          >
            {value == null ? <NoValue /> : rankShareLabel(value)}
          </ChartReading>
        );
      })}
    </ChartReadings>
  );
}

/**
 * How each player plays, as percentiles among all players on the same filters: one axis per side of the game, 50 the
 * median, higher always better. Each player gets a playstyle label from their strongest axes.
 */
export function PlaystyleRadarPanel({
  players,
  metrics,
  gameMode,
  className,
}: {
  players: PlaystylePlayer[];
  metrics: CompareMetrics;
  /** Street Brawl has no soul economy: no Farming axis. */
  gameMode: GameMode;
  /** Layout from the parent (grid placement). */
  className?: string;
}) {
  const { highlighted, toggleProps } = useSeriesHighlight();

  // A player whose numbers failed (a private account) drops out of the chart; the others still draw.
  const failedPlayers = players.filter((_, index) => metrics.failed[index]);
  const failed = metrics.populationFailed || (players.length > 0 && failedPlayers.length === players.length);
  // Drawn once the field and one player are in; a player still loading joins when their numbers arrive.
  const loading = metrics.populationPending || metrics.pending.every(Boolean);

  const axes = playstyleAxesFor(gameMode);
  const ranked: RadarPlayer[] = players.flatMap((player, index) => {
    const data = metrics.own[index];
    const percentiles = playstylePercentiles(metrics.population, data, gameMode);
    if (!data || Object.keys(percentiles).length === 0) return [];
    return [
      { player, key: `p${player.accountId}` as const, percentiles, playstyle: playstyleLabel(percentiles), own: data },
    ];
  });
  const rows: AxisRow[] = axes.map(({ axis, label, metricKey }) => ({
    axis: label,
    metricKey,
    ...Object.fromEntries(ranked.map(({ key, percentiles }) => [key, percentiles[axis]])),
  }));
  const summary =
    "Playstyle: each player's percentile among all players on the same filters, 50 is the median. " +
    ranked
      .map(
        (entry) =>
          `${entry.player.name}${entry.playstyle ? `, ${entry.playstyle.label}` : ""}: ` +
          axes
            .map(({ axis, label }) => {
              const value = entry.percentiles[axis];
              return `${label} ${value == null ? "no data" : rankShareLabel(value)}`;
            })
            .join(", "),
      )
      .join(". ");

  return (
    <Panel className={className}>
      <PanelHeader size="sm" title="Playstyle">
        <ChartLegend label="Reference">
          <ChartLegendItem color={CHART_COLOR.reference} shape="dashed">
            Median player
          </ChartLegendItem>
        </ChartLegend>
      </PanelHeader>
      {/* The plot takes the height its row gives the panel (beside records), from a readable minimum. */}
      <PanelBody size="sm" className="@container flex flex-1 flex-col">
        {failed ? (
          <ErrorState
            variant="inline"
            title="Some percentiles could not be loaded"
            onRetry={metrics.retry}
            retrying={metrics.retrying}
          />
        ) : loading ? (
          // The loaded panel's shape: the plot and a legend line a player, so nothing grows when the numbers land.
          <div className={PLOT_AND_LEGEND}>
            <ChartLoading label="Playstyle percentiles" size="fill" className="min-h-55" />
            <ChartLegend label="Players" orientation="vertical">
              {players.map((player) => (
                <ChartLegendItem key={player.accountId} color={player.color} shape="line">
                  <Stack gap={0} className="min-w-0 py-1">
                    <Text variant="label" tone="default" wrap="truncate" title={player.name}>
                      {player.name}
                    </Text>
                    <Text variant="caption" tone="muted">
                      <Skeleton className="inline-block h-3 w-32 align-middle" />
                    </Text>
                  </Stack>
                </ChartLegendItem>
              ))}
            </ChartLegend>
          </div>
        ) : ranked.length === 0 ? (
          <ChartEmpty label="playstyle data" />
        ) : (
          <Stack gap={3} className="flex-1">
            {failedPlayers.length > 0 && (
              <ErrorState
                variant="inline"
                title={`No playstyle for ${failedPlayers.map((player) => player.name).join(", ")}: their numbers did not load.`}
                onRetry={metrics.retry}
                retrying={metrics.retrying}
              />
            )}
            <div className={PLOT_AND_LEGEND}>
              <RadarChart
                label={summary}
                announce="label"
                size="fill"
                className="min-h-55"
                variant="bare"
                data={rows}
                axisKey="axis"
                domain={[0, 100]}
                baseline={50}
                highlighted={highlighted}
                tooltip={<AxisReadings players={ranked} />}
              >
                {ranked.map(({ player, key }) => (
                  <RadarSeries key={key} dataKey={key} name={player.name} color={player.color} />
                ))}
              </RadarChart>
              <ChartLegend label="Players: hover, focus or press one to single it out" orientation="vertical">
                {ranked.map((entry) => (
                  <ChartLegendToggle
                    key={entry.key}
                    color={entry.player.color}
                    shape="line"
                    {...toggleProps(entry.key)}
                  >
                    <Stack gap={0} className="min-w-0 py-1">
                      <Text variant="label" tone="default" wrap="truncate" title={entry.player.name}>
                        {entry.player.name}
                      </Text>
                      <Text variant="caption" tone="muted" className="line-clamp-2">
                        {playstyleLine(entry) ?? "Not enough data for a playstyle"}
                      </Text>
                    </Stack>
                  </ChartLegendToggle>
                ))}
              </ChartLegend>
            </div>
          </Stack>
        )}
      </PanelBody>
    </Panel>
  );
}
