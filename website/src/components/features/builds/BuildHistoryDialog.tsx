import { useQuery } from "@tanstack/react-query";
import { Download } from "lucide-react";
import { useId, useState } from "react";
import {
  Area,
  Bar,
  BarChart,
  CartesianGrid,
  ComposedChart,
  Line,
  Rectangle,
  ReferenceLine,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";

import { ChartReading, ChartReadings } from "~/components/patterns/charts/ChartReadings";
import { ChartSurface } from "~/components/patterns/charts/ChartSurface";
import {
  CHART_BASELINE,
  CHART_COLOR,
  CHART_CURSOR_BAND,
  CHART_CURSOR_LINE,
  CHART_GRID,
  CHART_MARGIN,
  CHART_X_AXIS,
  CHART_Y_AXIS,
} from "~/components/patterns/charts/theme";
import { useSharedAxisWidth } from "~/components/patterns/charts/useSharedAxisWidth";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Button } from "~/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "~/components/ui/dialog";
import { NoValue } from "~/components/ui/no-value";
import { ToggleGroup, ToggleGroupItem } from "~/components/ui/toggle-group";
import { day } from "~/dayjs";
import { sampleFloor } from "~/lib/account-filter";
import {
  BUILD_HISTORY_MIN_MATCHES,
  buildHistoryBuckets,
  FIRST_BUILD_STATS_TIMESTAMP,
  last30DaysStart,
} from "~/lib/build-history";
import { percentTicks, winRateDomain } from "~/lib/chart-axis";
import { downloadCsv } from "~/lib/download-csv";
import { formatPercent } from "~/lib/format";
import { wilsonScoreInterval } from "~/lib/wilson";
import { type BuildPurchaseFilters, buildHistoryQueryOptions } from "~/queries/hero-build-stats-query";

const WIN_RATE_COLOR = CHART_COLOR.winRate;
type Interval = "daily" | "weekly";
type HistoryRow = { bucket: number; matches: number; wins: number; losses: number; players: number };
type ChartPoint = HistoryRow & {
  winRate: number | null;
  confidence: [number, number] | null;
};

function withEmptyBuckets(
  rows: HistoryRow[],
  start: number,
  end: number,
  interval: Interval,
  minMatches: number,
): ChartPoint[] {
  const byBucket = new Map(rows.map((row) => [row.bucket, row]));
  return buildHistoryBuckets(start, end, interval).map((bucket) => {
    const { matches = 0, wins = 0, losses = 0, players = 0 } = byBucket.get(bucket) ?? {};
    const showRate = matches >= minMatches;
    return {
      bucket,
      matches,
      wins,
      losses,
      players,
      winRate: showRate ? wins / matches : null,
      confidence: showRate ? wilsonScoreInterval(wins, matches) : null,
    };
  });
}

function formatInterval([low, high]: readonly [number, number]) {
  return `${formatPercent(low)}–${formatPercent(high)}`;
}

function saveHistory(buildId: number, interval: Interval, points: ChartPoint[]) {
  const header = "period_start_utc,matches,wins,losses,players,win_rate,ci95_low,ci95_high";
  const rows = points.map(({ bucket, matches, wins, losses, players, winRate, confidence }) =>
    [
      day.unix(bucket).utc().format("YYYY-MM-DD"),
      matches,
      wins,
      losses,
      players,
      winRate,
      confidence?.[0],
      confidence?.[1],
    ].join(","),
  );
  downloadCsv(`build-${buildId}-${interval}.csv`, [header, ...rows].join("\n"));
}

interface BuildHistoryProps {
  heroId: number;
  buildId: number;
  name: string;
  publishedAt: number | null;
  filters: BuildPurchaseFilters;
}

export function BuildHistoryDialog({ onClose, ...props }: BuildHistoryProps & { onClose: () => void }) {
  return (
    <Dialog open onOpenChange={onClose}>
      <DialogContent size="xl" className="gap-3 p-4 @sm:p-6">
        <BuildHistory {...props} />
      </DialogContent>
    </Dialog>
  );
}

function BuildHistory({ heroId, buildId, name, publishedAt, filters }: BuildHistoryProps) {
  const [range, setRange] = useState<"recent" | "published">("recent");
  const [interval, setInterval] = useState<Interval>("weekly");
  const today = day.utc().startOf("day").unix();
  const publication = publishedAt && publishedAt > 0 ? publishedAt : null;
  const start = range === "published" && publication ? publication : last30DaysStart(today);
  const minUnixTimestamp = Math.max(start, FIRST_BUILD_STATS_TIMESTAMP);
  const query = useQuery(
    buildHistoryQueryOptions({
      heroId,
      heroBuildId: buildId,
      minUnixTimestamp,
      filters,
      interval,
    }),
  );
  // A patron's own matches show a win rate for every week they played.
  const historyFloor = sampleFloor(BUILD_HISTORY_MIN_MATCHES, filters.accountIds);
  const matches = query.data?.reduce((total, row) => total + row.matches, 0) ?? 0;
  const wins = query.data?.reduce((total, row) => total + row.wins, 0) ?? 0;
  const points =
    matches > 0 && query.data ? withEmptyBuckets(query.data, minUnixTimestamp, today, interval, historyFloor) : [];
  const period = interval === "weekly" ? "week" : "day";

  return (
    <>
      <DialogHeader>
        <DialogTitle>{name} · Stats over time</DialogTitle>
        <DialogDescription>Build #{buildId} · Uses the page’s rank, mode and match duration filters.</DialogDescription>
      </DialogHeader>
      <div className="flex flex-wrap items-center gap-2">
        <ToggleGroup
          type="single"
          variant="outline"
          aria-label="Date range"
          value={range}
          onValueChange={(value) => {
            if (value === "recent" || value === "published") setRange(value);
          }}
        >
          <ToggleGroupItem value="recent">Last 30 days</ToggleGroupItem>
          <ToggleGroupItem
            value="published"
            disabled={publication === null}
            aria-description={publication === null ? "Publication date unknown" : undefined}
          >
            Since published
          </ToggleGroupItem>
        </ToggleGroup>
        <ToggleGroup
          type="single"
          variant="outline"
          aria-label="Group by"
          value={interval}
          onValueChange={(value) => {
            if (value === "daily" || value === "weekly") setInterval(value);
          }}
        >
          <ToggleGroupItem value="daily">Daily</ToggleGroupItem>
          <ToggleGroupItem value="weekly">Weekly</ToggleGroupItem>
        </ToggleGroup>
        <Button
          className="@lg:ms-auto"
          variant="outline"
          size="sm"
          disabled={points.length === 0 || query.isError}
          onClick={() => saveHistory(buildId, interval, points)}
        >
          <Download aria-hidden="true" />
          Save data (CSV)
        </Button>
      </div>
      {start < FIRST_BUILD_STATS_TIMESTAMP && (
        <p className="text-sm text-muted-foreground">Build stats are available from March 1, 2026.</p>
      )}
      {query.isError ? (
        <ErrorState
          title="Could not load build history"
          onRetry={() => void query.refetch()}
          retrying={query.isFetching}
        />
      ) : query.isPending ? (
        <LoadingState />
      ) : points.length === 0 ? (
        <EmptyState variant="plain" title="No matches for this build in this period" />
      ) : (
        <>
          <p className="text-sm text-muted-foreground tabular-nums">
            <strong className="text-foreground">{formatPercent(wins / matches)}</strong> win rate over this period
            {" · "}
            {formatInterval(wilsonScoreInterval(wins, matches))} at 95% confidence
            {" · "}
            {matches.toLocaleString("en-US")} matches
          </p>
          <BuildHistoryCharts points={points} interval={interval} minMatches={historyFloor} />
          <p className="text-sm text-muted-foreground">
            {historyFloor > 1 &&
              `${period === "week" ? "Weeks" : "Days"} with fewer than ${historyFloor} matches have lighter bars and no win-rate point. `}
            Shading shows the 95% confidence interval.
          </p>
        </>
      )}
    </>
  );
}

function BuildHistoryCharts({
  points,
  interval,
  minMatches,
}: {
  points: ChartPoint[];
  interval: Interval;
  /** Buckets with fewer matches get lighter bars and no win rate. */
  minMatches: number;
}) {
  const syncId = useId();
  const { ref, width } = useSharedAxisWidth<HTMLDivElement>();
  const observedBounds = points.flatMap((point) => point.confidence ?? []);
  const rateDomain: [number, number] = observedBounds.length > 0 ? winRateDomain([0.5, ...observedBounds]) : [0, 1];
  const period = interval === "weekly" ? "week" : "day";
  const xAxis = {
    ...CHART_X_AXIS,
    dataKey: "bucket",
    scale: "band",
    tickFormatter: (bucket: number) => day.unix(bucket).utc().format("MMM D"),
    minTickGap: 16,
  } as const;

  return (
    <div ref={ref} className="min-w-0">
      <ChartSurface label={`Win rate by ${period}`} size="default" variant="bare">
        <ComposedChart data={points} syncId={syncId} margin={CHART_MARGIN}>
          <CartesianGrid {...CHART_GRID} />
          <XAxis {...xAxis} tick={false} height={4} />
          <YAxis
            {...CHART_Y_AXIS}
            width={width}
            domain={rateDomain}
            ticks={percentTicks(rateDomain)}
            tickFormatter={(value: number) => formatPercent(value, 0)}
          />
          <ReferenceLine y={0.5} {...CHART_BASELINE} />
          <Tooltip
            cursor={CHART_CURSOR_LINE}
            filterNull={false}
            isAnimationActive={false}
            content={({ active, payload }) => {
              const point = payload?.[0]?.payload as ChartPoint | undefined;
              if (!active || !point) return null;
              const date = day.unix(point.bucket).utc().format("MMM D, YYYY");
              return (
                <ChartReadings title={interval === "weekly" ? `Week of ${date}` : date}>
                  <ChartReading label="Win rate">
                    {point.winRate === null ? <NoValue /> : formatPercent(point.winRate)}
                  </ChartReading>
                  {point.confidence && (
                    <ChartReading label="95% confidence">{formatInterval(point.confidence)}</ChartReading>
                  )}
                  <ChartReading label="Matches">{point.matches.toLocaleString("en-US")}</ChartReading>
                  <ChartReading label="Wins">{point.wins.toLocaleString("en-US")}</ChartReading>
                  <ChartReading label="Losses">{point.losses.toLocaleString("en-US")}</ChartReading>
                  <ChartReading label="Players">{point.players.toLocaleString("en-US")}</ChartReading>
                </ChartReadings>
              );
            }}
          />
          <Area dataKey="confidence" stroke="none" fill={WIN_RATE_COLOR} fillOpacity={0.18} isAnimationActive={false} />
          <Line
            dataKey="winRate"
            stroke={WIN_RATE_COLOR}
            strokeWidth={2}
            dot={{ r: points.length > 60 ? 2 : 3, fill: WIN_RATE_COLOR, strokeWidth: 0 }}
            isAnimationActive={false}
          />
        </ComposedChart>
      </ChartSurface>
      <p className="text-sm text-muted-foreground">Matches per {period}</p>
      <ChartSurface label={`Matches by ${period}`} size="sm" variant="bare">
        <BarChart data={points} syncId={syncId} margin={CHART_MARGIN}>
          <XAxis {...xAxis} />
          <YAxis {...CHART_Y_AXIS} width={width} allowDecimals={false} tickCount={3} />
          <Tooltip cursor={CHART_CURSOR_BAND} content={() => null} />
          <Bar
            dataKey="matches"
            fill={WIN_RATE_COLOR}
            maxBarSize={40}
            isAnimationActive={false}
            shape={(props) => <Rectangle {...props} fillOpacity={Number(props.value) < minMatches ? 0.35 : 0.85} />}
          />
        </BarChart>
      </ChartSurface>
    </div>
  );
}
