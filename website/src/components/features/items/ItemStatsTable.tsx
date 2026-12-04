import type { AnalyticsApiItemStatsRequest, ItemStats, ItemWpaStats, WpaGrade } from "deadlock_api_client";
import {
  CheckIcon,
  CircleAlertIcon,
  CircleQuestionMarkIcon,
  ListFilterIcon,
  MinusIcon,
  PlusIcon,
  StarIcon,
  TriangleAlertIcon,
  XIcon,
} from "lucide-react";
import { parseAsStringLiteral, throttle, useQueryState } from "nuqs";
import {
  createContext,
  memo,
  type ReactNode,
  startTransition,
  use,
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
} from "react";

import { ItemCell } from "~/components/domain/assets/ItemCell";
import { ITEM_SLOTS, ItemSlotSelector } from "~/components/domain/selectors/ItemSlotSelector";
import {
  ItemTierSelector,
  NORMAL_ITEM_TIERS,
  STREET_BRAWL_ITEM_TIERS,
} from "~/components/domain/selectors/ItemTierSelector";
import {
  useItemLists,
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
import { formatStatValue } from "~/lib/stat-format";
import { wilsonScoreInterval } from "~/lib/wilson";
import type { SlimUpgrade } from "~/queries/asset-queries";

const SORT_FIELDS = ["winRate", "vsTier", "wpa", "matches", "pickVsTier", "buyTime", "kept", "name", "tier"] as const;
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

function toggled(set: Set<number>, id: number) {
  const next = new Set(set);
  if (!next.delete(id)) next.add(id);
  return next;
}

/** The set without the id: the same set when it does not hold it, so an unchanged list keeps its identity. */
function without(set: Set<number>, id: number) {
  if (!set.has(id)) return set;
  const next = new Set(set);
  next.delete(id);
  return next;
}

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
}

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
  isIncluded: boolean;
  isExcluded: boolean;
  wpaState: WpaColumnState;
  wpaScale: number;
  prevStatsMap?: Map<number, { winrate: number; pickrate: number; normalizedPickrate: number }>;
  onItemInclude: (item: number) => void;
  onItemExclude: (item: number) => void;
  details?: ReactNode;
}

/**
 * Index, item, tier, WPA, win rate and pick rate (each with its difference to the tier), buy time, kept, confidence
 * and the filter toggles; the expand toggle comes before them.
 */
const COLUMN_COUNT = 12;

export function getDisplayItemStats(
  data: ItemStats[] | undefined,
  assetsItems: SlimUpgrade[],
  wpaByItem?: ReadonlyMap<number, ItemWpaStats>,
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
    };
  });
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

const WPA_GRADE_NAMES: Record<WpaGrade, string> = {
  clearly_better: "Clearly helps",
  better: "Likely helps",
  unclear: "Unclear",
  worse: "Likely hurts",
  clearly_worse: "Clearly hurts",
};

function formatPp(value: number) {
  return `${value > 0 ? "+" : value < 0 ? "\u2212" : ""}${Math.abs(value).toFixed(1)} pp`;
}

/**
 * The bar scale of the WPA column: the 95th percentile of the interval ends, in whole pp, so a few rare items with very
 * wide intervals run off the edge instead of flattening every other band.
 */
function wpaScale(rows: readonly { wpa?: ItemWpaStats }[] | undefined): number {
  const ends = (rows ?? [])
    .flatMap((row) => (row.wpa ? [Math.abs(row.wpa.wpa_low), Math.abs(row.wpa.wpa_high)] : []))
    .sort((a, b) => a - b);
  if (ends.length === 0) return 1;
  return Math.max(1, Math.ceil(ends[Math.min(ends.length - 1, Math.floor(ends.length * 0.95))]));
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
  const significant = wpa.grade !== "unclear";
  return (
    <Tooltip
      content={
        <>
          <TooltipHeader title={grade} subtitle="Win probability added" />
          <TooltipStats>
            <TooltipStat label="WPA" value={formatPp(wpa.wpa)} />
            <TooltipStat label="Range" value={range} />
            <TooltipStat label="Purchases" value={wpa.purchases.toLocaleString("en-US")} />
          </TooltipStats>
        </>
      }
    >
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

const ItemStatsTableRow = memo(function ItemStatsTableRow({
  row,
  index,
  minWinRate,
  maxWinRate,
  minUsage,
  maxUsage,
  trendParams,
  isIncluded,
  isExcluded,
  wpaState,
  wpaScale,
  prevStatsMap,
  onItemInclude,
  onItemExclude,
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
      <TableCell className="hidden @4xl:table-cell">
        <WpaCell wpa={row.wpa} state={wpaState} scale={wpaScale} />
      </TableCell>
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
      <TableCell className="hidden text-center @5xl:table-cell">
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
      <TableCell width={130}>
        <div className="flex items-center justify-center gap-2">
          {/* Toggles rather than buttons that disable themselves: a disabled button drops the keyboard focus to the
              page, and pressing it again is the quickest way to take the item back out of the filter. */}
          <Button
            variant="positive-soft"
            size="icon-xs"
            aria-pressed={isIncluded}
            aria-label={`Include ${itemName} in filter`}
            title={isIncluded ? `Stop including ${itemName}` : `Include ${itemName} in filter`}
            onClick={(e) => {
              e.stopPropagation();
              onItemInclude(row.item_id);
            }}
          >
            {isIncluded ? (
              <CheckIcon aria-hidden="true" className="size-4" />
            ) : (
              <PlusIcon aria-hidden="true" className="size-4" />
            )}
          </Button>
          <Button
            variant="negative-soft"
            size="icon-xs"
            aria-pressed={isExcluded}
            aria-label={`Exclude ${itemName} from filter`}
            title={isExcluded ? `Stop excluding ${itemName}` : `Exclude ${itemName} from filter`}
            onClick={(e) => {
              e.stopPropagation();
              onItemExclude(row.item_id);
            }}
          >
            {isExcluded ? (
              <XIcon aria-hidden="true" className="size-4" />
            ) : (
              <MinusIcon aria-hidden="true" className="size-4" />
            )}
          </Button>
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
  const { includeItems, setIncludeItems, excludeItems, setExcludeItems } = useItemLists();
  const [nameQuery, setNameQuery] = useItemNameQuery();
  const [minPickRate, setMinPickRate] = useItemMinPickRate();
  const [winRateFloor, setWinRateFloor] = useItemMinWinRate();

  // Functional updates keep both callbacks stable, so a click re-renders one memoized row instead of the whole table.
  // An exclusion (or an inclusion the item fails) can take the row, and with it the focused toggle, off the table once
  // the new stats arrive. Focus then moves to the item filter in the page's filter row instead of falling to the page.
  const lastToggled = useRef<number | null>(null);

  // Pressing an item's include (or exclude) toggle again takes it back out of that list.
  const toggleInclude = useCallback(
    (id: number) => {
      lastToggled.current = id;
      startTransition(() => {
        void setIncludeItems((prev) => toggled(prev, id), together);
        void setExcludeItems((prev) => without(prev, id), together);
      });
    },
    [setIncludeItems, setExcludeItems],
  );
  const toggleExclude = useCallback(
    (id: number) => {
      lastToggled.current = id;
      startTransition(() => {
        void setExcludeItems((prev) => toggled(prev, id), together);
        void setIncludeItems((prev) => without(prev, id), together);
      });
    },
    [setIncludeItems, setExcludeItems],
  );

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
  const wpaBarScale = useMemo(() => wpaScale(data), [data]);

  const processedData = useMemo(() => {
    if (!data) return [];
    return [...data].sort((a, b) => {
      let aValue: number;
      let bValue: number;

      if (rowSortKey === "name") {
        const byName = (a.item?.name ?? "").localeCompare(b.item?.name ?? "");
        return rowSortDir === "asc" ? byName : -byName;
      }
      if (rowSortKey === "tier") {
        // Within a tier, the stronger item first, whichever way the tiers run.
        const byTier = rowSortDir === "asc" ? a.itemTier - b.itemTier : b.itemTier - a.itemTier;
        return byTier || b.wins / b.matches - a.wins / a.matches;
      }
      if (rowSortKey === "winRate") {
        aValue = a.wins / a.matches;
        bValue = b.wins / b.matches;
      } else if (rowSortKey === "vsTier") {
        aValue = a.vsTier;
        bValue = b.vsTier;
      } else if (rowSortKey === "wpa") {
        // Rows without a value last, whichever way the column runs.
        if (a.wpa === undefined || b.wpa === undefined)
          return (a.wpa === undefined ? 1 : 0) - (b.wpa === undefined ? 1 : 0);
        aValue = a.wpa.wpa;
        bValue = b.wpa.wpa;
      } else if (rowSortKey === "matches") {
        aValue = a.matches;
        bValue = b.matches;
      } else if (rowSortKey === "pickVsTier") {
        aValue = a.pickVsTier;
        bValue = b.pickVsTier;
      } else if (rowSortKey === "buyTime") {
        aValue = a.buyTime;
        bValue = b.buyTime;
      } else if (rowSortKey === "kept") {
        aValue = a.keptRate;
        bValue = b.keptRate;
      } else {
        return 0;
      }

      return rowSortDir === "asc" ? aValue - bValue : bValue - aValue;
    });
  }, [data, rowSortKey, rowSortDir]);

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

  useEffect(() => {
    const id = lastToggled.current;
    if (id === null || visibleData.some((row) => row.item_id === id)) return;
    lastToggled.current = null;
    if (document.activeElement !== document.body) return;
    document.querySelector<HTMLElement>('[data-item-filter] [data-slot="popover-trigger"]')?.focus();
  });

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
                  <SortableHeader
                    label="WPA"
                    sortKey="wpa"
                    activeSortKey={sort.sortKey}
                    sortDir={sort.dir}
                    onSortChange={toggleSort}
                    align="start"
                    className="hidden w-1/10 whitespace-nowrap @4xl:table-cell"
                    description={<WpaDescription state={wpaState} />}
                  />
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
                    className="hidden w-1/10 whitespace-nowrap @5xl:table-cell"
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
                  <TableHead className="text-center">
                    <ListFilterIcon
                      aria-hidden="true"
                      className="inline-block size-4 align-middle text-muted-foreground"
                    />
                    <span className="sr-only">Filter</span>
                  </TableHead>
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
                    isIncluded={includeItems.has(row.item_id)}
                    isExcluded={excludeItems.has(row.item_id)}
                    wpaState={wpaState}
                    wpaScale={wpaBarScale}
                    prevStatsMap={prevStatsMap}
                    onItemInclude={toggleInclude}
                    onItemExclude={toggleExclude}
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
