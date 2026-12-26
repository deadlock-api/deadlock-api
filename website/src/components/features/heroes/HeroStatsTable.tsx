import { Crosshair, HeartPulse, Skull, Sparkles, Swords, type LucideIcon } from "lucide-react";

import { HeroCell } from "~/components/domain/assets/HeroCell";
import { HeroDetailsTooltip } from "~/components/features/heroes/HeroDetailsTooltip";
import { HeroStatTrend } from "~/components/features/heroes/HeroStatTrend";
import { ChartSwatch } from "~/components/patterns/charts/ChartLegend";
import { CHART_COLOR, SERIES_COLORS } from "~/components/patterns/charts/theme";
import { ColumnFilter } from "~/components/patterns/data-table/ColumnFilter";
import { SortableHeader } from "~/components/patterns/data-table/SortableHeader";
import { ThresholdMenu } from "~/components/patterns/filter-bar/NumberSelector";
import { Panel, PanelHeader } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { Button } from "~/components/ui/button";
import { Delta } from "~/components/ui/delta";
import { ProgressBarSegment } from "~/components/ui/progress-bar";
import { SearchInput } from "~/components/ui/search-input";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { SortButton, ariaSort } from "~/components/ui/sort-button";
import { Inline } from "~/components/ui/stack";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "~/components/ui/table";
import { findKey } from "~/lib/find-keys";
import { formatPercent } from "~/lib/format";
import { Z_SCORE_BR_WEIGHT, Z_SCORE_PR_WEIGHT, Z_SCORE_WR_WEIGHT } from "~/lib/hero-scoring";

import {
  type HeroStatsRowData,
  type HeroStatsTableFilters,
  type HeroStatsTableState,
  type HeroType,
  type HeroTypeGroupData,
  useHeroStatsTable,
} from "./useHeroStatsTable";

/** The pick rate column's filter: round thresholds of the metric it shows, in percent. */
const PICK_RATE_PRESETS = [0, 5, 10, 20, 30, 50] as const;
/** The win rate column's filter: round thresholds around even, in percent. */
const WIN_RATE_PRESETS = [0, 45, 48, 50, 52, 55] as const;

const COMPACT_MATCHES = new Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 });

const HERO_TYPE_CONFIG: Record<HeroType, { label: string; color: string; icon: LucideIcon }> = {
  assassin: { label: "Assassin", color: SERIES_COLORS[5], icon: Skull },
  brawler: { label: "Brawler", color: SERIES_COLORS[0], icon: Swords },
  healer: { label: "Healer", color: SERIES_COLORS[7], icon: HeartPulse },
  marksman: { label: "Marksman", color: SERIES_COLORS[1], icon: Crosshair },
  mystic: { label: "Mystic", color: SERIES_COLORS[3], icon: Sparkles },
};

/** The overall hero stats: one table, or one panel per hero type. Logic lives in `useHeroStatsTable`. */
export function HeroStatsTable({
  onClearNameQuery,
  onNameQueryChange,
  onMinPickRateChange,
  onMinWinRateChange,
  ...filters
}: HeroStatsTableFilters & {
  onClearNameQuery?: () => void;
  /** Puts a name search in the Hero column's head (a `ColumnFilter`). */
  onNameQueryChange?: (query: string) => void;
  /** Puts a minimum in the pick rate column's head (a `ColumnFilter`), of the metric the column shows. */
  onMinPickRateChange?: (percent: number) => void;
  /** Puts a minimum in the Win Rate column's head (a `ColumnFilter`). */
  onMinWinRateChange?: (percent: number) => void;
}) {
  const table = useHeroStatsTable(filters);
  const minPickRate = filters.minPickRate ?? 0;
  const metricLabel =
    table.pickRateMode === "presence" ? "Presence" : table.pickRateMode === "banRate" ? "Ban Rate" : "Pick Rate";
  const rateFilter = onMinPickRateChange && (
    <ColumnFilter label={metricLabel} active={minPickRate > 0}>
      <ThresholdMenu
        label={`Min ${metricLabel.toLowerCase()}`}
        presets={PICK_RATE_PRESETS}
        max={100}
        format={(value) => `${value}%`}
        value={minPickRate}
        onValueChange={onMinPickRateChange}
      />
    </ColumnFilter>
  );
  const minWinRate = filters.minWinRate ?? 0;
  const winRateFilter = onMinWinRateChange && (
    <ColumnFilter label="Win Rate" active={minWinRate > 0}>
      <ThresholdMenu
        label="Min win rate"
        presets={WIN_RATE_PRESETS}
        max={100}
        format={(value) => `${value}%`}
        value={minWinRate}
        onValueChange={onMinWinRateChange}
      />
    </ColumnFilter>
  );
  const nameFilter = onNameQueryChange && (
    <ColumnFilter label="Hero" active={!!filters.nameQuery?.trim()} onReset={() => onNameQueryChange("")}>
      <SearchInput
        value={filters.nameQuery ?? ""}
        onValueChange={onNameQueryChange}
        placeholder="Find a hero…"
        aria-label="Filter heroes by name"
        size="sm"
      />
    </ColumnFilter>
  );

  if (table.isLoading) {
    return <LoadingState label="hero stats" align="center" />;
  }

  if (table.isError) {
    return (
      <ErrorState
        title="Unable to load hero stats"
        description="Your filters are still selected. Try loading the data again."
        retrying={table.retrying}
        onRetry={table.retry}
      />
    );
  }

  if (table.rows.length === 0) {
    // The table's head, and its column filters, go with the rows: the empty state offers their way back.
    const byRate = (minPickRate > 0 && onMinPickRateChange) || (minWinRate > 0 && onMinWinRateChange);
    return (
      <EmptyState
        title={
          !table.hasData
            ? "No hero stats for these filters"
            : byRate
              ? "No heroes match these filters"
              : "No heroes match your search"
        }
        description={
          !table.hasData
            ? "Try a wider date range, more ranks, or lower match requirements."
            : byRate
              ? undefined
              : "Try another hero name or clear your search."
        }
        action={
          table.hasData &&
          (byRate ? (
            <Button
              variant="outline"
              onClick={() => {
                onMinPickRateChange?.(0);
                onMinWinRateChange?.(0);
                onClearNameQuery?.();
              }}
            >
              Clear filters
            </Button>
          ) : (
            onClearNameQuery && (
              <Button variant="outline" onClick={onClearNameQuery}>
                Clear search
              </Button>
            )
          ))
        }
      />
    );
  }

  if (table.groups) {
    return (
      <StaleOverlay active={table.isStale} label="hero stats" className="flex flex-col gap-4">
        {table.groups.map(
          (group) =>
            group.visible.length > 0 && (
              <HeroTypeGroup
                key={group.type}
                group={group}
                table={table}
                nameFilter={nameFilter}
                rateFilter={rateFilter}
                winRateFilter={winRateFilter}
              />
            ),
        )}
      </StaleOverlay>
    );
  }

  return (
    <StaleOverlay active={table.isStale} label="hero stats" className="flex flex-col gap-3">
      <Table aria-label="Hero stats" density="compact" overflowIndicator="none" className="tabular-nums">
        <HeroStatsHeader table={table} nameFilter={nameFilter} rateFilter={rateFilter} winRateFilter={winRateFilter} />
        <TableBody>
          {table.rows.map(({ rank, hero }) => (
            <HeroStatsRow key={hero.row.hero_id} rank={rank} hero={hero} table={table} />
          ))}
        </TableBody>
      </Table>
    </StaleOverlay>
  );
}

function GroupStat({
  label,
  value,
  delta,
  polarity,
}: {
  label: string;
  value: number;
  delta?: number;
  polarity?: React.ComponentProps<typeof Delta>["polarity"];
}) {
  return (
    <div className="flex items-center gap-1.5">
      <span className="text-muted-foreground">{label}</span>
      <span className="font-semibold">{(value * 100).toFixed(1)}%</span>
      {delta !== undefined && <Delta value={delta} polarity={polarity} className="text-xs" />}
    </div>
  );
}

/** What every change in the table compares against, read before it by screen readers. */
const PREVIOUS_PERIOD = "change versus the previous period";

/** The panel of one hero type: its share of picks (or bans, or presence) and win rate, over its heroes' table. */
function HeroTypeGroup({
  group,
  table,
  nameFilter,
  rateFilter,
  winRateFilter,
}: {
  group: HeroTypeGroupData;
  table: HeroStatsTableState;
  nameFilter?: React.ReactNode;
  rateFilter?: React.ReactNode;
  winRateFilter?: React.ReactNode;
}) {
  const config = HERO_TYPE_CONFIG[group.type];
  return (
    <Panel>
      <PanelHeader
        icon={config.icon}
        accent={config.color}
        title={
          <>
            {config.label}{" "}
            <span className="font-normal text-muted-foreground">
              ({group.visible.length} of {group.heroes.length} heroes)
            </span>
          </>
        }
      >
        <div className="flex flex-wrap items-center gap-x-6 gap-y-1 text-sm">
          <GroupStat label="Win Rate:" value={group.winRate} delta={group.winRateDelta} />
          {table.pickRateMode === "banRate" ? (
            <GroupStat label="Ban Rate:" value={group.banRate} delta={group.banRateDelta} polarity="lower-is-better" />
          ) : table.pickRateMode === "presence" ? (
            <GroupStat label="Presence Share:" value={group.presenceShare} delta={group.presenceShareDelta} />
          ) : (
            <GroupStat label="Pick Share:" value={group.pickShare} delta={group.pickShareDelta} />
          )}
        </div>
      </PanelHeader>
      <Table
        aria-label={`${config.label} hero stats`}
        density="compact"
        overflowIndicator="none"
        className="tabular-nums"
      >
        <HeroStatsHeader table={table} nameFilter={nameFilter} rateFilter={rateFilter} winRateFilter={winRateFilter} />
        <TableBody>
          {group.visible.map(({ rank, hero }) => (
            <HeroStatsRow key={hero.row.hero_id} rank={rank} hero={hero} table={table} />
          ))}
        </TableBody>
      </Table>
    </Panel>
  );
}

function HeroStatsHeader({
  table,
  nameFilter,
  rateFilter,
  winRateFilter,
}: {
  table: HeroStatsTableState;
  nameFilter?: React.ReactNode;
  /** The pick rate column's filter, after its sort button. */
  rateFilter?: React.ReactNode;
  winRateFilter?: React.ReactNode;
}) {
  const { sortKey, sortDir, onSort, pickRateMode, normalized } = table;
  // "desc" is the default direction of every column; for names it means A to Z, so the arrow and aria-sort both say
  // ascending.
  const heroSortDir = sortDir === "desc" ? "asc" : "desc";
  return (
    <TableHeader tone="muted">
      <TableRow>
        <TableHead
          aria-sort={ariaSort(sortKey === "hero", heroSortDir)}
          // A phone keeps the pinned column to the hero itself, so a swipe shows more than one stat column.
          className="w-1/100 @md/table:min-w-40"
          data-pinned
        >
          <span className="inline-flex items-center gap-1">
            <span aria-label="Rank">#</span>
            <SortButton active={sortKey === "hero"} sortDir={heroSortDir} align="start" onClick={() => onSort("hero")}>
              <span>Hero</span>
            </SortButton>
            {nameFilter}
          </span>
        </TableHead>
        <SortableHeader
          label="Win Rate"
          sortKey="winrate"
          activeSortKey={sortKey}
          sortDir={sortDir}
          onSortChange={onSort}
          className="w-19/100 text-center"
          filter={winRateFilter}
        />
        <TableHead aria-sort={ariaSort(sortKey === "pickRate", sortDir)} className="w-19/100 text-center">
          <Inline justify="center" wrap="nowrap" className="inline-flex">
            {table.hasBans ? (
              <Segmented
                size="sm"
                width="hug"
                // One line, so the column widens to fit it: wrapped into a fifth of the table, the switch stacked its
                // three options and made the whole header row 60-80px tall.
                className="flex-nowrap"
                aria-label="Pick rate column metric"
                value={pickRateMode}
                onValueChange={table.onPickRateModeChange}
              >
                {/* The swatches are the key to the presence bar's two colors. */}
                <SegmentedItem value="pickRate" onClick={() => table.onPickRateModeClick("pickRate")}>
                  <ChartSwatch color={CHART_COLOR.pickRate} size="sm" />
                  {normalized ? "Pick Rate (Norm.)" : "Pick Rate"}
                </SegmentedItem>
                <SegmentedItem value="banRate" onClick={() => table.onPickRateModeClick("banRate")}>
                  <ChartSwatch color={CHART_COLOR.comparison} size="sm" />
                  Ban Rate
                </SegmentedItem>
                <SegmentedItem value="presence" onClick={() => table.onPickRateModeClick("presence")}>
                  Presence
                </SegmentedItem>
              </Segmented>
            ) : (
              <span>{normalized ? "Pick Rate (Normalized)" : "Pick Rate"}</span>
            )}
            <SortButton
              active={sortKey === "pickRate"}
              sortDir={sortDir}
              onClick={() => onSort("pickRate")}
              aria-label={`Sort by ${pickRateMode === "presence" ? "presence" : pickRateMode === "banRate" ? "ban rate" : "pick rate"}`}
            />
            {rateFilter}
          </Inline>
        </TableHead>
        <SortableHeader
          label="Z-Score"
          sortKey="zScore"
          activeSortKey={sortKey}
          sortDir={sortDir}
          onSortChange={onSort}
          className="w-19/100 text-center"
          description={
            <>
              Combines win rate, pick rate, and ban rate using z-scores (standard deviations from the mean). Weights:{" "}
              {Z_SCORE_WR_WEIGHT * 100}% win rate, {Z_SCORE_PR_WEIGHT * 100}% pick rate, {Z_SCORE_BR_WEIGHT * 100}% ban
              rate. Positive = above average, negative = below average.
            </>
          }
        />
        <SortableHeader
          label="Over/Under"
          sortKey="residual"
          activeSortKey={sortKey}
          sortDir={sortDir}
          onSortChange={onSort}
          className="w-19/100 text-center"
          description={
            <>
              How much a hero over- or underperforms relative to their draft prevalence. Uses LOESS smoothing (locally
              weighted regression) on log(presence) vs win rate, where presence = pick rate + ban rate. Weighted by
              sample size. Positive = overperforming, negative = underperforming for how often they appear in the draft.
            </>
          }
        />
        <TableHead className="w-1/20 text-center">Details</TableHead>
      </TableRow>
    </TableHeader>
  );
}

function HeroStatsRow({ rank, hero, table }: { rank: number; hero: HeroStatsRowData; table: HeroStatsTableState }) {
  const { row, heroName } = hero;
  const { scales, trend } = table;
  const trendProps = {
    ...trend,
    heroId: row.hero_id,
    heroName: heroName ?? `Hero ${row.hero_id}`,
    deltaLabel: PREVIOUS_PERIOD,
  };
  return (
    <TableRow data-find={findKey.hero(row.hero_id)}>
      <TableCell data-pinned>
        <Inline wrap="nowrap">
          <span className="min-w-4 text-center font-semibold">{rank}</span>
          {/* The sample size under the name, as in the item table. In a narrow table it stays, shortened ("19K"):
            without it a phone lost how much a win rate rests on. The short form is generated content with empty alt
            text, so the page text (crawlers, screen readers, copy) holds the count once. */}
          <HeroCell
            heroId={row.hero_id}
            linkToDetail
            meta={
              <span
                data-compact={COMPACT_MATCHES.format(row.matches)}
                className="before:content-[attr(data-compact)_/_''] @md/table:before:content-none"
              >
                <span className="@max-md/table:sr-only">{row.matches.toLocaleString("en-US")} matches</span>
              </span>
            }
          />
        </Inline>
      </TableCell>
      <TableCell>
        <HeroStatTrend
          {...trendProps}
          stat="winRate"
          min={scales.winRate.min}
          max={scales.winRate.max}
          value={hero.winRate}
          color={CHART_COLOR.primary}
          label={`${formatPercent(hero.winRate)} `}
          delta={hero.winRateDelta}
        />
      </TableCell>
      <TableCell>
        {table.pickRateMode === "presence" ? (
          <HeroStatTrend
            {...trendProps}
            stat="presence"
            min={scales.presence.min}
            max={scales.presence.max}
            value={hero.presence}
            label={
              <span className="flex flex-wrap items-baseline gap-x-1 gap-y-0.5">
                <span className="flex items-baseline gap-1">
                  <span className="text-chart-4">
                    {(hero.pickRate * 100).toFixed(1)}%<span className="sr-only"> pick rate</span>
                  </span>
                  {hero.pickRateDelta !== undefined && (
                    <>
                      <span className="sr-only">{PREVIOUS_PERIOD}</span>
                      <Delta value={hero.pickRateDelta} className="text-xs" />
                    </>
                  )}
                </span>
                <span className="text-muted-foreground" aria-hidden="true">
                  +
                </span>
                <span className="flex items-baseline gap-1">
                  <span className="text-chart-5">
                    {(hero.banRate * 100).toFixed(1)}%<span className="sr-only"> ban rate</span>
                  </span>
                  {hero.banRateDelta !== undefined && (
                    <>
                      <span className="sr-only">{PREVIOUS_PERIOD}</span>
                      <Delta value={hero.banRateDelta} className="text-xs" />
                    </>
                  )}
                </span>
              </span>
            }
            delta={undefined}
          >
            <ProgressBarSegment value={hero.pickRate} color={CHART_COLOR.pickRate} />
            <ProgressBarSegment value={hero.banRate} color={CHART_COLOR.comparison} />
          </HeroStatTrend>
        ) : table.pickRateMode === "banRate" ? (
          <HeroStatTrend
            {...trendProps}
            stat="banRate"
            min={scales.banRate.min}
            max={scales.banRate.max}
            value={hero.banRate}
            color={CHART_COLOR.comparison}
            label={`${(hero.banRate * 100).toFixed(1)}% `}
            delta={hero.banRateDelta}
          />
        ) : (
          <HeroStatTrend
            {...trendProps}
            stat="pickRate"
            min={scales.matches.min}
            max={scales.matches.max}
            value={row.matches}
            color={CHART_COLOR.pickRate}
            label={`${formatPercent(table.normalized ? hero.normalizedPickRate : hero.pickRate)} `}
            delta={table.normalized ? hero.normalizedPickRateDelta : hero.pickRateDelta}
          />
        )}
      </TableCell>
      <TableCell>
        <HeroStatTrend
          {...trendProps}
          stat="zScore"
          min={scales.zScore.min}
          max={scales.zScore.max}
          origin={0}
          value={hero.zScore}
          color={hero.zScore >= 0 ? CHART_COLOR.positive : CHART_COLOR.negative}
          label={`${hero.zScore >= 0 ? "+" : ""}${hero.zScore.toFixed(2)}`}
          delta={hero.zScoreDelta}
          deltaFormat="number"
        />
      </TableCell>
      <TableCell>
        <HeroStatTrend
          {...trendProps}
          stat="residual"
          min={scales.residual.min}
          max={scales.residual.max}
          origin={0}
          value={hero.residual}
          color={hero.residual >= 0 ? SERIES_COLORS[2] : CHART_COLOR.neutral}
          label={`${hero.residual >= 0 ? "+" : ""}${(hero.residual * 100).toFixed(2)}%`}
          delta={hero.residualDelta}
        />
      </TableCell>
      <TableCell className="text-center">
        <HeroDetailsTooltip
          row={row}
          heroName={heroName}
          pickRate={hero.pickRate}
          gameMode={table.gameMode}
          swap={hero.swap}
        />
      </TableCell>
    </TableRow>
  );
}
