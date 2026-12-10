import type { AnalyticsApiItemStatsRequest, ItemStats, ItemWpaStats } from "deadlock_api_client";
import { CircleAlertIcon, CircleQuestionMarkIcon, StarIcon, TriangleAlertIcon } from "lucide-react";
import { parseAsStringLiteral, throttle, useQueryState } from "nuqs";
import { createContext, memo, type ReactNode, startTransition, use, useDeferredValue, useMemo } from "react";

import { ItemCell } from "~/components/domain/assets/ItemCell";
import { WpaDetails } from "~/components/domain/assets/WpaDetails";
import { ITEM_SLOTS, ItemSlotSelector } from "~/components/domain/selectors/ItemSlotSelector";
import {
  ItemTierSelector,
  NORMAL_ITEM_TIERS,
  STREET_BRAWL_ITEM_TIERS,
} from "~/components/domain/selectors/ItemTierSelector";
import {
  useItemMinPickRate,
  useItemMinWinRate,
  useItemNameQuery,
  useItemSlots,
  useItemTiers,
} from "~/components/features/items/ItemStatsControls";
import { ItemStatTrend, ItemTrendValue } from "~/components/features/items/ItemStatTrend";
import { CHART_COLOR } from "~/components/patterns/charts/theme";
import { ColumnFilter } from "~/components/patterns/data-table/ColumnFilter";
import { ExpandableRow, ExpandableRowToggle } from "~/components/patterns/data-table/ExpandableRow";
import { SortableHeader } from "~/components/patterns/data-table/SortableHeader";
import { ThresholdMenu } from "~/components/patterns/filter-bar/NumberSelector";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { Badge } from "~/components/ui/badge";
import { Button } from "~/components/ui/button";
import { Delta } from "~/components/ui/delta";
import { anyValue } from "~/components/ui/hooks/any-selection";
import { sortParams, useSort } from "~/components/ui/hooks/use-sort";
import { NoValue } from "~/components/ui/no-value";
import { DivergingBar } from "~/components/ui/rate-bar";
import { SearchInput } from "~/components/ui/search-input";
import { Skeleton } from "~/components/ui/skeleton";
import { Stack } from "~/components/ui/stack";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "~/components/ui/table";
import { Tooltip, TooltipHeader, TooltipStat, TooltipStats, TooltipTarget } from "~/components/ui/tooltip";
import { useHydrated } from "~/hooks/useHydrated";
import { findKey } from "~/lib/find-keys";
import { formatPercent } from "~/lib/format";
import { itemKeptRate, itemTierTotals, itemVsTier, type ItemVsTier } from "~/lib/item-table-trends";
import { formatPp, WPA_GRADE_NAMES, wpaBarScale, wpaSignificant } from "~/lib/item-wpa";
import { formatStatValue } from "~/lib/stat-format";
import { cn } from "~/lib/utils";
import { wilsonScoreInterval } from "~/lib/wilson";
import type { SlimUpgrade } from "~/queries/asset-queries";

const SORT_FIELDS = [
  "winRate",
  "vsTier",
  "enhanced",
  "wpa",
  "matches",
  "pickVsTier",
  "buyTime",
  "kept",
  "name",
  "tier",
] as const;
type SortField = (typeof SORT_FIELDS)[number];
const parseAsSortField = parseAsStringLiteral(SORT_FIELDS);
const parseAsSortDirection = parseAsStringLiteral(["asc", "desc"] as const);
/**
 * Filter and sort choices re-render the table in a transition, so the tap paints first. The URL update is throttled,
 * not debounced (the app default): nuqs keeps debounced values in a sync external store, which defeats the transition.
 * Two lists changed by one tap also land in one history entry.
 */
const together = { limitUrlUpdates: throttle(50) };

/** The Pick Rate column's filter: round thresholds of the normalized pick rate, in percent. */
const PICK_RATE_PRESETS = [0, 5, 10, 20, 30, 50] as const;
/** The Win Rate column's filter: round thresholds around even, in percent. */
const WIN_RATE_PRESETS = [0, 45, 48, 50, 52, 55] as const;

/** An item's pick rate as its column shows it: whole percent of the most bought item's matches. */
function normalizedPickPercent(matches: number, maxUsage: number) {
  return maxUsage > 0 ? Math.round((matches / maxUsage) * 100) : 0;
}

/** Rows in the server-rendered HTML; a tall screen shows about 15. */
const SERVER_ROWS = 30;

/** The counts of the row a `details` slot is rendered in. */
export interface ItemStatsRow {
  itemId: number;
  matches: number;
}

const ItemStatsRowContext = createContext<ItemStatsRow | null>(null);

/** The row around an `ItemStatsTable` `details` slot: which item it expands, and its counts. */
export function useItemStatsRow(): ItemStatsRow {
  const row = use(ItemStatsRowContext);
  if (!row) throw new Error("useItemStatsRow must be used inside the details of an ItemStatsTable row");
  return row;
}

interface ItemStatsTableProps {
  data: DisplayItemStats[] | undefined;
  isLoading: boolean;
  isRefetching?: boolean;
  minWinRate: number;
  maxWinRate: number;
  minUsage: number;
  maxUsage: number;
  /** The request behind `data`: hovering a win rate charts that item's win rate over time from it. */
  trendParams: AnalyticsApiItemStatsRequest;
  prevStatsMap?: Map<number, { winrate: number; pickrate: number; normalizedPickrate: number }>;
  /** Where the WPA column's values stand: loading, answered, or not available for these filters. */
  wpaState: WpaColumnState;
  /**
   * Where the Enhanced column's values stand. Without it the column is left out: only Street Brawl has enhanced items, and
   * the explorer asks for them for one hero only.
   */
  enhancedState?: EnhancedColumnState;
  /**
   * What a row shows when expanded. Rendered inside each row's context, so it reads the row with `useItemStatsRow()`.
   * Without it the rows do not expand.
   */
  details?: ReactNode;
}

export interface DisplayItemStats extends ItemVsTier {
  item?: SlimUpgrade;
  item_id: number;
  wins: number;
  losses: number;
  matches: number;
  players: number;
  winRate: number;
  itemTier: number;
  /** Average buy time in seconds. */
  buyTime: number;
  /** The share of purchases still owned when the match ended (not sold, and not used up by an upgrade). */
  keptRate: number;
  confidenceTier: number;
  confidenceWidth: number;
  confidenceBaselineWidth: number;
  confidenceBaselineLower: number;
  confidenceBaselineUpper: number;
  confidenceUpper: number;
  confidenceLower: number;
  /** The item's win probability added, when the WPA answer has a row for it. */
  wpa?: ItemWpaStats;
  /** Its enhanced Street Brawl draft picks against its normal ones, when the enhanced answer has a row for it. */
  enhanced?: EnhancedItemStats;
}

/** An item's enhanced picks (a Street Brawl draft offer of the item's enhanced version) beside its normal picks. */
export interface EnhancedItemStats {
  matches: number;
  winRate: number;
  /** The 95% range of the enhanced win rate. */
  lower: number;
  upper: number;
  /** The win rate of the item's other, normal picks; undefined when every pick was enhanced. */
  normalWinRate: number | undefined;
  /** The share of the item's picks that were enhanced. */
  share: number;
}

/** The Enhanced column's source: loading, answered (rows without a value had too few enhanced picks), or failed. */
export type EnhancedColumnState = "pending" | "ready" | "error";

/**
 * The WPA column's source. `ready`: rows without a value had too few purchases; `clamped` when the answer covers only the
 * last days of a long period. `unavailable`: the filters ask for something WPA does not measure.
 */
export type WpaColumnState =
  | { status: "pending" }
  | { status: "ready"; clamped: boolean; days: number }
  | { status: "unavailable"; reason: string }
  | { status: "error" };

interface ItemStatsTableRowProps {
  row: DisplayItemStats;
  index: number;
  minWinRate: number;
  maxWinRate: number;
  minUsage: number;
  maxUsage: number;
  trendParams: AnalyticsApiItemStatsRequest;
  wpaState: WpaColumnState;
  wpaScale: number;
  enhancedState?: EnhancedColumnState;
  prevStatsMap?: Map<number, { winrate: number; pickrate: number; normalizedPickrate: number }>;
  details?: ReactNode;
}

/**
 * Index, item, tier, WPA (Enhanced in Street Brawl, after the rates), win rate and pick rate (each with its difference to
 * the tier), buy time, kept, confidence; the expand toggle comes before them.
 */
const COLUMN_COUNT = 11;

/**
 * WPA measures Normal matches only and enhanced items exist in Street Brawl only, so a table shows one of the two. Enhanced
 * is the wider (its label), so it comes in one step later and takes Bought At's step, which moves one further: Street
 * Brawl's table is never wider than Normal's, and Street Brawl buys in fixed phases between rounds anyway.
 */
const WPA_COLUMN_CLASS = "hidden w-1/10 whitespace-nowrap @4xl:table-cell";
const ENHANCED_COLUMN_CLASS = "hidden w-1/10 whitespace-nowrap @5xl:table-cell";
/** Bought At's step: one later in Street Brawl, where the Enhanced column takes this one. */
function boughtAtStep(enhancedState: EnhancedColumnState | undefined) {
  return enhancedState === undefined ? "@5xl:table-cell" : "@6xl:table-cell";
}

export function getDisplayItemStats(
  data: ItemStats[] | undefined,
  assetsItems: SlimUpgrade[],
  wpaByItem?: ReadonlyMap<number, ItemWpaStats>,
  enhancedByItem?: ReadonlyMap<number, ItemStats>,
): DisplayItemStats[] {
  if (!data || data.length === 0) return [];
  const baselineRow = data.reduce((max, d) => (d.matches > max.matches ? d : max), data[0]);
  const [baselineLower, baselineUpper] = wilsonScoreInterval(baselineRow.wins, baselineRow.matches);
  const baselineWidth = baselineUpper - baselineLower;
  const itemsById = new Map(assetsItems.map((item) => [item.id, item]));
  const tierOf = (d: ItemStats) => itemsById.get(d.item_id)?.item_tier || 0;
  const tierTotals = itemTierTotals(data, tierOf);

  return data.map((d): DisplayItemStats => {
    const item = itemsById.get(d.item_id);
    const [lower, upper] = wilsonScoreInterval(d.wins, d.matches);

    const width = upper - lower;
    const widthDiff = width - baselineWidth;
    let confidenceTier = 5;

    if (widthDiff > 0.15) confidenceTier = 1;
    else if (widthDiff > 0.1) confidenceTier = 2;
    else if (widthDiff > 0.07) confidenceTier = 3;
    else if (widthDiff > 0.02) confidenceTier = 4;

    return {
      ...d,
      item,
      winRate: d.wins / d.matches,
      itemTier: tierOf(d),
      ...itemVsTier(d, tierTotals.get(tierOf(d))),
      buyTime: d.avg_buy_time_s,
      keptRate: itemKeptRate(d),
      confidenceTier: confidenceTier,
      confidenceWidth: width,
      confidenceBaselineWidth: baselineWidth,
      confidenceBaselineLower: baselineLower,
      confidenceBaselineUpper: baselineUpper,
      confidenceUpper: upper,
      confidenceLower: lower,
      wpa: wpaByItem?.get(d.item_id),
      enhanced: enhancedStats(d, enhancedByItem?.get(d.item_id)),
    };
  });
}

/** `row`'s enhanced picks, from the answer that counts only those; `row` counts both kinds. */
function enhancedStats(row: ItemStats, enhanced: ItemStats | undefined): EnhancedItemStats | undefined {
  if (!enhanced || enhanced.matches === 0) return undefined;
  const [lower, upper] = wilsonScoreInterval(enhanced.wins, enhanced.matches);
  const normalMatches = row.matches - enhanced.matches;
  return {
    matches: enhanced.matches,
    winRate: enhanced.wins / enhanced.matches,
    lower,
    upper,
    normalWinRate: normalMatches > 0 ? (row.wins - enhanced.wins) / normalMatches : undefined,
    share: Math.min(enhanced.matches / row.matches, 1),
  };
}

// Confidence tier is 1-5
// 1 is the worst, 5 is the best, from "Very low" to "Very high"
const CONFIDENCE_NAMES: Record<number, string> = {
  1: "Very low",
  2: "Low",
  3: "Moderate",
  4: "High",
  5: "Very high",
};

/** The confidence mark of an item row; its tooltip says what the mark rests on. */
function ConfidenceTierBadge({ row }: { row: DisplayItemStats }) {
  const tier = row.confidenceTier;
  const getConfidenceLabel = (t: number) => {
    switch (t) {
      case 1:
        // Big warning, something more extreme than alert
        return <CircleAlertIcon aria-hidden="true" />;
      case 2:
        // Warning: a glyph of its own, so Low does not pass for Moderate
        return <TriangleAlertIcon aria-hidden="true" />;
      case 3:
        // Question
        return <CircleQuestionMarkIcon aria-hidden="true" />;
      case 4:
        // Star
        return <StarIcon aria-hidden="true" />;
      case 5:
        // Two stars
        return (
          <>
            <StarIcon aria-hidden="true" />
            <StarIcon aria-hidden="true" />
          </>
        );
      default:
        return <CircleQuestionMarkIcon aria-hidden="true" />;
    }
  };

  // One glyph and one tone per tier: very low in the loss color, low a warning, moderate quiet, high a gain.
  const variant = tier === 1 ? "negative" : tier === 2 ? "warning" : tier >= 4 ? "positive" : "muted";

  const name = CONFIDENCE_NAMES[tier] ?? "Unknown";
  const percent = (value: number) => `${(value * 100).toFixed(1)}%`;

  return (
    <Tooltip
      content={
        <>
          <TooltipHeader title={`${name} confidence`} />
          <TooltipStats>
            <TooltipStat label="Win rate" value={percent(row.winRate)} />
            <TooltipStat
              label="95% range"
              value={`${percent(row.confidenceLower)} to ${percent(row.confidenceUpper)}`}
            />
            <TooltipStat label="Matches" value={row.matches.toLocaleString("en-US")} />
          </TooltipStats>
        </>
      }
    >
      <TooltipTarget aria-label={`${name} confidence`}>
        <Badge variant={variant} glyph={tier >= 4 ? "solid" : "outline"}>
          {getConfidenceLabel(tier)}
        </Badge>
      </TooltipTarget>
    </Tooltip>
  );
}

/**
 * An item's WPA: the band is its range on the column's shared scale, the dot the value, the tick zero. Colored where the
 * range leaves out zero; the tooltip gives the grade, range and purchases.
 */
function WpaCell({ wpa, state, scale }: { wpa: ItemWpaStats | undefined; state: WpaColumnState; scale: number }) {
  if (state.status === "pending") return <Skeleton className="h-4 w-full" />;
  if (state.status === "unavailable") return <NoValue label="Not available for these filters" />;
  if (state.status === "error") return <NoValue label="Failed to load" />;
  if (!wpa) return <NoValue label="Too few purchases" />;
  const grade = WPA_GRADE_NAMES[wpa.grade];
  const range = `${formatPp(wpa.wpa_low)} to ${formatPp(wpa.wpa_high)}`;
  const significant = wpaSignificant(wpa);
  return (
    <Tooltip content={<WpaDetails wpa={wpa} />}>
      <TooltipTarget display="block" aria-label={`WPA ${formatPp(wpa.wpa)}, range ${range}, ${grade}`}>
        <Stack gap={1}>
          <DivergingBar
            value={wpa.wpa}
            scale={scale}
            interval={[wpa.wpa_low, wpa.wpa_high]}
            tone={significant ? undefined : "muted"}
            className="w-full"
          />
          <Delta value={wpa.wpa} format="number" unit=" pp" zero="visible" significant={significant} />
        </Stack>
      </TooltipTarget>
    </Tooltip>
  );
}

/**
 * An item's enhanced win rate, and below it the difference to its normal picks: colored only where the enhanced rate's
 * 95% range leaves out the normal rate. The tooltip gives both rates and how many picks were enhanced.
 */
function EnhancedCell({
  enhanced,
  state,
  itemName,
}: {
  enhanced: EnhancedItemStats | undefined;
  state: EnhancedColumnState;
  itemName: string;
}) {
  if (state === "pending") return <Skeleton className="h-4 w-full" />;
  if (state === "error") return <NoValue label="Failed to load" />;
  if (!enhanced) return <NoValue label="Too few enhanced picks" />;
  const { normalWinRate } = enhanced;
  const difference = normalWinRate === undefined ? undefined : enhanced.winRate - normalWinRate;
  const significant = normalWinRate !== undefined && (enhanced.lower > normalWinRate || enhanced.upper < normalWinRate);
  return (
    <Tooltip
      content={
        <>
          <TooltipHeader title={`Enhanced ${itemName}`} />
          <TooltipStats>
            <TooltipStat label="Enhanced win rate" value={formatPercent(enhanced.winRate)} />
            <TooltipStat
              label="Normal win rate"
              value={normalWinRate === undefined ? "None" : formatPercent(normalWinRate)}
            />
            <TooltipStat label="Enhanced picks" value={enhanced.matches.toLocaleString("en-US")} />
            <TooltipStat label="Share of picks" value={formatPercent(enhanced.share)} />
          </TooltipStats>
        </>
      }
    >
      <TooltipTarget
        display="block"
        aria-label={`Enhanced win rate ${formatPercent(enhanced.winRate)}${
          difference === undefined ? "" : `, ${formatPp(difference * 100)} vs normal`
        }`}
      >
        <Stack gap={1}>
          <span>{formatPercent(enhanced.winRate)}</span>
          <Delta value={difference} unit=" pp" zero="visible" significant={significant} />
        </Stack>
      </TooltipTarget>
    </Tooltip>
  );
}

const ItemStatsTableRow = memo(function ItemStatsTableRow({
  row,
  index,
  minWinRate,
  maxWinRate,
  minUsage,
  maxUsage,
  trendParams,
  wpaState,
  wpaScale,
  enhancedState,
  prevStatsMap,
  details,
}: ItemStatsTableRowProps) {
  const itemName = row.item?.name ?? "Unknown Item";
  const rowContext = useMemo((): ItemStatsRow => ({ itemId: row.item_id, matches: row.matches }), [row]);
  const prev = prevStatsMap?.get(row.item_id);
  const trend = { params: trendParams, itemId: row.item_id, itemName };

  const cells = (
    <>
      {details !== undefined && (
        <TableCell className="w-4 text-center">
          <ExpandableRowToggle label={`purchase analysis for ${itemName}`} />
        </TableCell>
      )}
      <TableCell className="hidden text-center font-semibold @md:table-cell">{index + 1}</TableCell>
      <TableCell data-pinned>
        {/* Narrow in a phone-sized table, so the win rate beside it stays on screen. */}
        <ItemCell
          item={row.item}
          linkToDetail
          meta={
            // Rounded where the cell is narrow, so the count stays whole beside the name.
            <>
              <span className="@md:hidden">
                {row.matches.toLocaleString("en-US", { notation: "compact", maximumFractionDigits: 0 })} matches
              </span>
              <span className="hidden @md:inline">{row.matches.toLocaleString("en-US")} matches</span>
            </>
          }
          className="max-w-30 @md:max-w-64"
        />
      </TableCell>
      <TableCell className="hidden @md:table-cell">
        <div className="flex items-center gap-2">{row.item?.item_tier ?? "?"}</div>
      </TableCell>
      {enhancedState === undefined && (
        <TableCell className={WPA_COLUMN_CLASS}>
          <WpaCell wpa={row.wpa} state={wpaState} scale={wpaScale} />
        </TableCell>
      )}
      <TableCell>
        <ItemStatTrend
          params={trendParams}
          itemId={row.item_id}
          itemName={itemName}
          stat="winRate"
          min={minWinRate}
          max={maxWinRate}
          value={row.wins / row.matches}
          color={CHART_COLOR.primary}
          label={`${formatPercent(row.wins / row.matches)} `}
          delta={prev !== undefined ? row.wins / row.matches - prev.winrate : undefined}
        />
      </TableCell>
      <TableCell className="hidden text-center @4xl:table-cell">
        <ItemTrendValue {...trend} stat="vsTier">
          {/* Colored only where the item's 95% range leaves out its tier's win rate. */}
          <Delta
            value={row.vsTier}
            unit=" pp"
            zero="visible"
            significant={row.confidenceLower > row.tierWinRate || row.confidenceUpper < row.tierWinRate}
          />
        </ItemTrendValue>
      </TableCell>
      {enhancedState !== undefined && (
        <TableCell className={ENHANCED_COLUMN_CLASS}>
          <EnhancedCell enhanced={row.enhanced} state={enhancedState} itemName={itemName} />
        </TableCell>
      )}
      <TableCell>
        <ItemStatTrend
          params={trendParams}
          itemId={row.item_id}
          itemName={itemName}
          stat="pickRate"
          min={minUsage}
          max={maxUsage}
          value={row.matches}
          color={CHART_COLOR.pickRate}
          label={`${Math.round((row.matches / maxUsage) * 100).toFixed(0)}%`}
          delta={prev !== undefined ? row.matches / maxUsage - prev.normalizedPickrate : undefined}
        />
      </TableCell>
      <TableCell className="hidden text-center @6xl:table-cell">
        <ItemTrendValue {...trend} stat="pickVsTier">
          {formatStatValue(row.pickVsTier, "multiple")}
        </ItemTrendValue>
      </TableCell>
      <TableCell className={cn("hidden text-center", boughtAtStep(enhancedState))}>
        <ItemTrendValue {...trend} stat="buyTime">
          {formatStatValue(row.buyTime, "duration")}
        </ItemTrendValue>
      </TableCell>
      <TableCell className="hidden text-center @6xl:table-cell">
        <ItemTrendValue {...trend} stat="kept">
          {formatPercent(row.keptRate, 0)}
        </ItemTrendValue>
      </TableCell>
      <TableCell className="hidden text-center @md:table-cell">
        <div className="inline-flex">
          <ConfidenceTierBadge row={row} />
        </div>
      </TableCell>
    </>
  );

  const find = findKey.item(row.item_id);
  if (details === undefined) {
    return <TableRow data-find={find}>{cells}</TableRow>;
  }

  return (
    <ExpandableRow
      data-find={find}
      colSpan={COLUMN_COUNT + 1}
      details={
        // Keep chart contents out of the table's intrinsic column sizing, while allowing natural height.
        <div className="[contain:inline-size]">
          <ItemStatsRowContext value={rowContext}>{details}</ItemStatsRowContext>
        </div>
      }
    >
      {cells}
    </ExpandableRow>
  );
});

/** What the WPA column measures, and what its values cover under the current filters. */
function WpaDescription({ state }: { state: WpaColumnState }) {
  return (
    <Stack gap={2}>
      <p>
        Win probability added, in percentage points: how much more often the buyer's team won than teams that bought
        another item of the same tier in the same situation (hero, game time and how likely they were to win at that
        moment). Unlike the win rate, it does not credit an item for being bought by teams that were already winning.
      </p>
      <p>
        The band is the range the value likely lies in, the dot the value, the tick zero. Colored where the range leaves
        out zero. Recent days weigh more.
      </p>
      {state.status === "ready" && state.clamped && <p>Covers the last {state.days} days of the period.</p>}
      {state.status === "unavailable" && <p>Not available for these filters: {state.reason}</p>}
    </Stack>
  );
}

export function ItemStatsTable({
  data,
  isLoading,
  isRefetching = false,
  minWinRate,
  maxWinRate,
  minUsage,
  maxUsage,
  trendParams,
  prevStatsMap,
  wpaState,
  enhancedState,
  details,
}: ItemStatsTableProps) {
  const [sortField, setSortField] = useQueryState("item_sort_field", parseAsSortField.withDefault("winRate"));
  const [sortDirection, setSortDirection] = useQueryState(
    "item_sort_direction",
    parseAsSortDirection.withDefault("desc"),
  );

  const sort = useSort<SortField>({
    ...sortParams([sortField, setSortField], [sortDirection, setSortDirection], together),
    // Names, tiers and buy times read from the top down (A first, tier 1 first, the earliest buy first); other numbers
    // from the largest.
    firstDir: (field) => (field === "name" || field === "tier" || field === "buyTime" ? "asc" : "desc"),
  });
  const toggleSort = (field: SortField) => startTransition(() => sort.toggle(field));

  const [itemTiers, setItemTiers] = useItemTiers();
  // Only Street Brawl sells tier 5 items, so the tier filter offers 5 when the answer has one.
  const offeredTiers = data?.some((row) => row.itemTier === 5) ? STREET_BRAWL_ITEM_TIERS : NORMAL_ITEM_TIERS;
  const [itemSlots, setItemSlots] = useItemSlots();
  const [nameQuery, setNameQuery] = useItemNameQuery();
  const [minPickRate, setMinPickRate] = useItemMinPickRate();
  const [winRateFloor, setWinRateFloor] = useItemMinWinRate();

  // The header and filters answer a click at once; the ~150 rows (a few hundred ms of style and layout on a phone)
  // follow in a deferred render, marked busy until they catch up.
  const rowSortKey = useDeferredValue(sort.sortKey);
  const rowSortDir = useDeferredValue(sort.dir);
  const rowTiers = useDeferredValue(itemTiers);
  const rowSlots = useDeferredValue(itemSlots);
  const rowMinPickRate = useDeferredValue(minPickRate);
  const rowWinRateFloor = useDeferredValue(winRateFloor);
  const rowsCatchingUp =
    rowSortKey !== sort.sortKey ||
    rowSortDir !== sort.dir ||
    rowTiers !== itemTiers ||
    rowSlots !== itemSlots ||
    rowMinPickRate !== minPickRate ||
    rowWinRateFloor !== winRateFloor;

  // One scale for every row, from all of them, so a filter or search does not rescale the bands.
  const wpaScale = useMemo(() => wpaBarScale(data?.map((row) => row.wpa) ?? []), [data]);

  // A link sorted by a column the mode leaves out (Enhanced outside Street Brawl, WPA in it) sorts by win rate.
  const hiddenSortKey = enhancedState === undefined ? "enhanced" : "wpa";
  const rowSortField = rowSortKey === hiddenSortKey ? "winRate" : rowSortKey;
  const processedData = useMemo(() => {
    if (!data) return [];
    return [...data].sort((a, b) => {
      let aValue: number;
      let bValue: number;

      if (rowSortField === "name") {
        const byName = (a.item?.name ?? "").localeCompare(b.item?.name ?? "");
        return rowSortDir === "asc" ? byName : -byName;
      }
      if (rowSortField === "tier") {
        // Within a tier, the stronger item first, whichever way the tiers run.
        const byTier = rowSortDir === "asc" ? a.itemTier - b.itemTier : b.itemTier - a.itemTier;
        return byTier || b.wins / b.matches - a.wins / a.matches;
      }
      if (rowSortField === "winRate") {
        aValue = a.wins / a.matches;
        bValue = b.wins / b.matches;
      } else if (rowSortField === "vsTier") {
        aValue = a.vsTier;
        bValue = b.vsTier;
      } else if (rowSortField === "enhanced") {
        // Rows without a value last, whichever way the column runs.
        if (a.enhanced === undefined || b.enhanced === undefined)
          return (a.enhanced === undefined ? 1 : 0) - (b.enhanced === undefined ? 1 : 0);
        aValue = a.enhanced.winRate;
        bValue = b.enhanced.winRate;
      } else if (rowSortField === "wpa") {
        // Rows without a value last, whichever way the column runs.
        if (a.wpa === undefined || b.wpa === undefined)
          return (a.wpa === undefined ? 1 : 0) - (b.wpa === undefined ? 1 : 0);
        aValue = a.wpa.wpa;
        bValue = b.wpa.wpa;
      } else if (rowSortField === "matches") {
        aValue = a.matches;
        bValue = b.matches;
      } else if (rowSortField === "pickVsTier") {
        aValue = a.pickVsTier;
        bValue = b.pickVsTier;
      } else if (rowSortField === "buyTime") {
        aValue = a.buyTime;
        bValue = b.buyTime;
      } else if (rowSortField === "kept") {
        aValue = a.keptRate;
        bValue = b.keptRate;
      } else {
        return 0;
      }

      return rowSortDir === "asc" ? aValue - bValue : bValue - aValue;
    });
  }, [data, rowSortField, rowSortDir]);

  // Echo keystrokes before filtering and rendering the rows.
  const nameTerm = useDeferredValue(nameQuery).trim().toLowerCase();

  const shownTiers = anyValue(offeredTiers, rowTiers);
  const visibleData = processedData.filter(
    (row) =>
      shownTiers.includes(row.itemTier) &&
      normalizedPickPercent(row.matches, maxUsage) >= rowMinPickRate &&
      // As the column reads it, to a tenth of a percent.
      Math.round(row.winRate * 1000) / 10 >= rowWinRateFloor &&
      (rowSlots.length === 0 || !row.item || rowSlots.includes(row.item.item_slot_type)) &&
      (!nameTerm || (row.item?.name ?? "").toLowerCase().includes(nameTerm)),
  );

  // The server sends the first rows only: all ~150 made the page's HTML over 2 MB, past what Googlebot reads. The rest,
  // far below the fold, render right after hydration.
  const hydrated = useHydrated();
  const renderedData = hydrated ? visibleData : visibleData.slice(0, SERVER_ROWS);

  return (
    // Not a live region: it holds the whole table, which a screen reader would then read out on every sort.
    <Stack gap={4} aria-busy={isLoading}>
      {isLoading ? (
        <LoadingState label="item statistics" align="center" />
      ) : (
        <StaleOverlay active={isRefetching} label="item statistics">
          {/* A size container, so a phone drops the rank, tier and confidence columns (row order is the rank, the tier
              a filter above) and keeps the win rate, which the table is sorted by, on screen. The columns beside the
              rates come in as the table widens, each where the whole table still fits without scrolling sideways. */}
          <div className="@container">
            <Table aria-label="Item statistics" density="compact" className="tabular-nums">
              <TableHeader tone="muted">
                <TableRow>
                  {details !== undefined && (
                    <TableHead className="w-4 text-center">
                      <span className="sr-only">Details</span>
                    </TableHead>
                  )}
                  <TableHead className="hidden w-1/100 text-center @md:table-cell">#</TableHead>
                  <SortableHeader
                    label="Item"
                    sortKey="name"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    // As narrow as its longest name, like the hero table's Hero column: the room goes to the rates.
                    className="w-1/100 text-start"
                    data-pinned
                    filter={
                      <ColumnFilter
                        label="Item"
                        active={!!nameQuery.trim() || itemSlots.length < ITEM_SLOTS.length}
                        onReset={() =>
                          startTransition(() => {
                            void setNameQuery(null);
                            void setItemSlots(null, together);
                          })
                        }
                      >
                        <SearchInput
                          value={nameQuery}
                          onValueChange={(next) => void setNameQuery(next || null)}
                          placeholder="Filter by name…"
                          aria-label="Filter items by name"
                          size="sm"
                        />
                        <ItemSlotSelector
                          value={itemSlots}
                          onValueChange={(slots) => startTransition(() => void setItemSlots(slots, together))}
                        />
                        {/* The Tier column, and its own filter, are hidden on a phone: there the tiers sit here. */}
                        <div className="md:hidden">
                          <ItemTierSelector
                            tiers={offeredTiers}
                            value={itemTiers}
                            // Every tier is the default: left out of the URL, so a link from Normal still shows Street
                            // Brawl's tier 5.
                            onValueChange={(tiers) =>
                              startTransition(
                                () => void setItemTiers(tiers.length === offeredTiers.length ? null : tiers, together),
                              )
                            }
                          />
                        </div>
                      </ColumnFilter>
                    }
                  />
                  <SortableHeader
                    label="Tier"
                    sortKey="tier"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    className="hidden w-1/100 text-start @md:table-cell"
                    filter={
                      <ColumnFilter
                        label="Tier"
                        active={itemTiers.length > 0}
                        onReset={() => startTransition(() => void setItemTiers(null, together))}
                      >
                        <ItemTierSelector
                          tiers={offeredTiers}
                          value={itemTiers}
                          // Every tier is the default: left out of the URL, so a link from Normal still shows Street
                          // Brawl's tier 5.
                          onValueChange={(tiers) =>
                            startTransition(
                              () => void setItemTiers(tiers.length === offeredTiers.length ? null : tiers, together),
                            )
                          }
                        />
                      </ColumnFilter>
                    }
                  />
                  {enhancedState === undefined && (
                    <SortableHeader
                      label="WPA"
                      sortKey="wpa"
                      activeSortKey={sort.sortKey}
                      sortDir={sort.dir}
                      onSortChange={toggleSort}
                      align="start"
                      className={WPA_COLUMN_CLASS}
                      description={<WpaDescription state={wpaState} />}
                    />
                  )}
                  <SortableHeader
                    label="Win Rate"
                    sortKey="winRate"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    className="w-1/4 text-start"
                    filter={
                      <ColumnFilter label="Win Rate" active={winRateFloor > 0}>
                        <ThresholdMenu
                          label="Min win rate"
                          presets={WIN_RATE_PRESETS}
                          max={100}
                          format={(value) => `${value}%`}
                          value={winRateFloor}
                          onValueChange={(next) =>
                            startTransition(() => void setWinRateFloor(next > 0 ? next : null, together))
                          }
                        />
                      </ColumnFilter>
                    }
                  />
                  <SortableHeader
                    // Both differences to the tier read "vs Tier" beside their rate; the hidden part tells them apart
                    // in a screen reader's column names.
                    label={
                      <>
                        <span className="sr-only">Win rate </span>vs Tier
                      </>
                    }
                    sortKey="vsTier"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    className="hidden w-1/10 whitespace-nowrap @4xl:table-cell"
                  />
                  {enhancedState !== undefined && (
                    <SortableHeader
                      label="Enhanced"
                      sortKey="enhanced"
                      activeSortKey={sort.sortKey}
                      sortDir={sort.dir}
                      onSortChange={toggleSort}
                      className={ENHANCED_COLUMN_CLASS}
                    />
                  )}
                  <SortableHeader
                    // Relative to the most bought item, like the hero tables' normalized pick rate; the item page's
                    // "Bought" is the share of players instead, so a bare "Pick Rate" read as a contradiction.
                    label="Pick Rate (Normalized)"
                    sortKey="matches"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    // Allowed onto two lines, so the long label does not set the bar's width.
                    className="w-1/4 text-start whitespace-normal"
                    filter={
                      <ColumnFilter label="Pick Rate" active={minPickRate > 0}>
                        <ThresholdMenu
                          label="Min pick rate"
                          presets={PICK_RATE_PRESETS}
                          step={5}
                          max={100}
                          format={(value) => `${value}%`}
                          value={minPickRate}
                          onValueChange={(next) =>
                            startTransition(() => void setMinPickRate(next > 0 ? next : null, together))
                          }
                        />
                      </ColumnFilter>
                    }
                  />
                  <SortableHeader
                    label={
                      <>
                        <span className="sr-only">Pick rate </span>vs Tier
                      </>
                    }
                    sortKey="pickVsTier"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    className="hidden w-1/10 whitespace-nowrap @6xl:table-cell"
                  />
                  <SortableHeader
                    label="Bought At"
                    sortKey="buyTime"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    className={cn("hidden w-1/10 whitespace-nowrap", boughtAtStep(enhancedState))}
                  />
                  <SortableHeader
                    label="Kept"
                    sortKey="kept"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    className="hidden w-1/10 whitespace-nowrap @6xl:table-cell"
                  />
                  <TableHead className="hidden w-1/100 text-center @md:table-cell">Confidence</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody aria-busy={rowsCatchingUp || undefined}>
                {renderedData.map((row, index) => (
                  <ItemStatsTableRow
                    key={row.item_id}
                    row={row}
                    index={index}
                    minWinRate={minWinRate}
                    maxWinRate={maxWinRate}
                    minUsage={minUsage}
                    maxUsage={maxUsage}
                    trendParams={trendParams}
                    wpaState={wpaState}
                    wpaScale={wpaScale}
                    enhancedState={enhancedState}
                    prevStatsMap={prevStatsMap}
                    details={details}
                  />
                ))}
              </TableBody>
            </Table>
          </div>
          {/* A search or filter that leaves nothing would otherwise read as a table that failed to fill. */}
          {visibleData.length === 0 && (
            <EmptyState
              variant="inline"
              title={nameTerm ? `No items match "${nameQuery.trim()}"` : "No items match these filters"}
              action={
                nameTerm ? (
                  <Button variant="outline" size="sm" onClick={() => void setNameQuery(null)}>
                    Clear search
                  </Button>
                ) : undefined
              }
            />
          )}
        </StaleOverlay>
      )}
    </Stack>
  );
}
