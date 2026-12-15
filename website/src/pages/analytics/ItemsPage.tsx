import { parseAsArrayOf, parseAsInteger, throttle, useQueryState } from "nuqs";
import { lazy, startTransition, Suspense } from "react";

import { Filter } from "~/components/domain/filters";
import { ItemCombFilters } from "~/components/features/items/ItemCombFilters";
import { ItemPurchaseMetricFilter, useItemPurchaseMetric } from "~/components/features/items/ItemPurchaseMetricFilter";
import { Disclosure } from "~/components/patterns/content/Disclosure";
import { ResponsiveTab, ResponsiveTabsList } from "~/components/patterns/navigation/ResponsiveTabsList";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { Section } from "~/components/patterns/page/Section";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Inline } from "~/components/ui/stack";
import { Tabs, TabsContent } from "~/components/ui/tabs";
import { useAccountFilter } from "~/hooks/useAccountFilter";
import { useAnalyticsTab } from "~/hooks/useAnalyticsTab";
import { useKnownHeroId } from "~/hooks/useAssetById";
import { useDateRangeState } from "~/hooks/useDateRangeState";
import { useMinMatchesState } from "~/hooks/useMinMatchesState";
import { useModeState } from "~/hooks/useModeState";
import { analyticsTabPath, ANALYTICS_VIEWS } from "~/lib/analytics-tabs";
import { DEFAULT_MODE, getEffectiveRankRange, MODES } from "~/lib/game-mode";
import { WPA_MODES } from "~/lib/item-wpa";
import { DEFAULT_RANK_RANGE } from "~/lib/rank-utils";

const ItemPurchaseAnalysis = lazy(() =>
  import("~/components/features/items/ItemPurchaseAnalysis").then((m) => ({ default: m.ItemPurchaseAnalysis })),
);
const ItemStatsExplorer = lazy(() =>
  import("~/components/features/items/ItemStatsExplorer").then((m) => ({ default: m.ItemStatsExplorer })),
);
const BuildFlowExplorer = lazy(() =>
  import("~/components/features/items/BuildFlowExplorer").then((m) => ({ default: m.BuildFlowExplorer })),
);
const ItemCombStatsTable = lazy(() =>
  import("~/components/features/items/ItemCombStatsTable").then((m) => ({ default: m.ItemCombStatsTable })),
);

/**
 * A filter choice re-renders the open view in a transition, so the tap paints first (a synchronous rank choice cost ~280 ms
 * on a 4x-throttled phone). The URL update is throttled, not debounced (the app default): nuqs keeps debounced values
 * in a sync external store, which defeats the transition. Two bounds changed by one choice land in one history entry.
 */
const together = { limitUrlUpdates: throttle(50) };

/** Items, combos and build steps seen in fewer matches are left out; the server prefetches ask for the same. */
const DEFAULT_MIN_MATCHES = 10;

export function ItemsPage() {
  const { mode, setMode, gameMode, matchMode } = useModeState();
  const [minRankId, setMinRankId] = useQueryState("min_rank", parseAsInteger.withDefault(DEFAULT_RANK_RANGE.min));
  const [maxRankId, setMaxRankId] = useQueryState("max_rank", parseAsInteger.withDefault(DEFAULT_RANK_RANGE.max));
  const [heroParam, setHero] = useQueryState("hero", parseAsInteger);
  const hero = useKnownHeroId(heroParam);
  const [enemies, setEnemies] = useQueryState("enemy", parseAsArrayOf(parseAsInteger).withDefault([]));
  const [minBoughtAtS, setMinBoughtAtS] = useQueryState("min_bought_at", parseAsInteger);
  const [maxBoughtAtS, setMaxBoughtAtS] = useQueryState("max_bought_at", parseAsInteger);
  const { period, startDate, endDate, prevStartDate, prevEndDate, handlePeriodChange, defaultPeriod } =
    useDateRangeState();
  const { effectiveMinRankId, effectiveMaxRankId } = getEffectiveRankRange(mode, minRankId, maxRankId);
  const { accountId, accountIds, setAccountId } = useAccountFilter();
  const { minMatches, setMinMatches, defaultMinMatches } = useMinMatchesState(
    "min_matches",
    DEFAULT_MIN_MATCHES,
    accountIds,
  );

  const [tab, setTab] = useAnalyticsTab("items");
  // Build Designer and Item Combos do not take a purchase window; a filter there would silently do nothing.
  const purchaseWindowTab = tab === "item-stats" || tab === "item-purchase-analysis";
  const { metric, setMetric } = useItemPurchaseMetric();
  // The purchase analysis in WPA offers only the filters WPA can answer: no enemy heroes, Normal ranked or all matches.
  // A hand-made URL in another mode keeps every mode on offer, and the chart says why WPA cannot show it.
  const wpaView = tab === "item-purchase-analysis" && metric === "wpa";
  const offeredModes = wpaView && WPA_MODES.includes(mode) ? WPA_MODES : MODES;

  return (
    <PageShell>
      <PageHeader title={ANALYTICS_VIEWS.items[tab].heading} description={ANALYTICS_VIEWS.items[tab].summary}>
        <p>
          Analyze item win rates with statistical confidence intervals, optimal purchase timing, and the best item
          combinations for Deadlock. Filter by hero, rank, and patch to build smarter and climb the ladder. Statistics
          use Wilson score intervals for reliable estimates even on less popular items.
        </p>
      </PageHeader>

      <Tabs value={tab ?? undefined} onValueChange={(value) => setTab(value as typeof tab)} className="w-full gap-3">
        <ResponsiveTabsList aria-label="Item stats sections">
          <ResponsiveTab value="item-stats" href={analyticsTabPath("items", "item-stats")}>
            Overall Stats
          </ResponsiveTab>
          <ResponsiveTab value="item-purchase-analysis" href={analyticsTabPath("items", "item-purchase-analysis")}>
            Purchase Analysis
          </ResponsiveTab>
          <ResponsiveTab value="build-flow" href={analyticsTabPath("items", "build-flow")}>
            Build Designer
          </ResponsiveTab>
          <ResponsiveTab value="item-combos" href={analyticsTabPath("items", "item-combos")}>
            Combos
          </ResponsiveTab>
        </ResponsiveTabsList>

        <Filter.Root>
          <Filter.Account value={accountId} onValueChange={(next) => startTransition(() => setAccountId(next))} />
          <Filter.Hero
            value={hero}
            onValueChange={(next) => startTransition(() => void setHero(next, together))}
            allowNull
          />
          <Filter.ModeWithRank
            modes={offeredModes}
            value={{ mode, rank: [minRankId, maxRankId] }}
            defaultValue={{ mode: DEFAULT_MODE, rank: [DEFAULT_RANK_RANGE.min, DEFAULT_RANK_RANGE.max] }}
            onValueChange={(next) => {
              if (next.mode !== mode) setMode(next.mode);
              if (next.rank[0] !== minRankId || next.rank[1] !== maxRankId) {
                startTransition(() => {
                  void setMinRankId(next.rank[0], together);
                  void setMaxRankId(next.rank[1], together);
                });
              }
            }}
          />
          <Filter.SeasonPatchDate value={period} onValueChange={handlePeriodChange} defaultValue={defaultPeriod} />
          {tab === "item-combos" && <ItemCombFilters />}
          {tab === "item-purchase-analysis" && (
            <ItemPurchaseMetricFilter
              value={metric}
              onValueChange={(next) => {
                // WPA covers Normal matches with ranked ones among them: another mode moves to the default.
                if (next === "wpa" && !WPA_MODES.includes(mode)) setMode(DEFAULT_MODE);
                startTransition(() => void setMetric(next, together));
              }}
            />
          )}
          <Disclosure title="Advanced" variant="inline" className="w-full">
            <Inline>
              {/* Only the purchase analysis in win rate reads the item win rates the enemy filter narrows: WPA, in the
                  item table and as the purchase analysis's metric, cannot take it. */}
              {tab === "item-purchase-analysis" && !wpaView && (
                <Filter.Hero
                  selection="multiple"
                  label="Against"
                  emptyLabel="Any"
                  value={enemies}
                  onValueChange={(next) =>
                    startTransition(() => void setEnemies(next.length > 0 ? next : null, together))
                  }
                />
              )}
              {purchaseWindowTab && (
                <Filter.TimeRange
                  value={[minBoughtAtS ?? undefined, maxBoughtAtS ?? undefined]}
                  onValueChange={([min, max]) =>
                    startTransition(() => {
                      void setMinBoughtAtS(min ?? null, together);
                      void setMaxBoughtAtS(max ?? null, together);
                    })
                  }
                  label="Time"
                  title="Purchase Time Window"
                />
              )}
              <Filter.MinMatches
                value={minMatches}
                onValueChange={(next) => startTransition(() => void setMinMatches(next, together))}
                defaultValue={defaultMinMatches}
              />
            </Inline>
          </Disclosure>
        </Filter.Root>
        <TabsContent value="item-stats">
          <Section titleDisplay="hidden" title="Overall Item Stats">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <ItemStatsExplorer
                  sortBy="winrate"
                  minRankId={effectiveMinRankId}
                  maxRankId={effectiveMaxRankId}
                  minDate={startDate || undefined}
                  maxDate={endDate || undefined}
                  prevMinDate={prevStartDate}
                  prevMaxDate={prevEndDate}
                  hero={hero}
                  minMatches={minMatches}
                  minBoughtAtS={minBoughtAtS ?? undefined}
                  maxBoughtAtS={maxBoughtAtS ?? undefined}
                  gameMode={gameMode}
                  matchMode={matchMode}
                  accountIds={accountIds}
                />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>
        <TabsContent value="item-purchase-analysis">
          <Section titleDisplay="hidden" title="Item Purchase Analysis">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <ItemPurchaseAnalysis
                  minRankId={effectiveMinRankId}
                  maxRankId={effectiveMaxRankId}
                  minDate={startDate || undefined}
                  maxDate={endDate || undefined}
                  hero={hero}
                  enemies={enemies}
                  minMatches={minMatches}
                  minBoughtAtS={minBoughtAtS ?? undefined}
                  maxBoughtAtS={maxBoughtAtS ?? undefined}
                  gameMode={gameMode}
                  matchMode={matchMode}
                  accountIds={accountIds}
                  metric={metric}
                />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>
        <TabsContent value="build-flow">
          <Section titleDisplay="hidden" title="Build Designer">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <BuildFlowExplorer
                  heroId={hero}
                  minRankId={effectiveMinRankId}
                  maxRankId={effectiveMaxRankId}
                  minDate={startDate || undefined}
                  maxDate={endDate || undefined}
                  minMatches={minMatches}
                  gameMode={gameMode}
                  matchMode={matchMode}
                  accountIds={accountIds}
                />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>
        <TabsContent value="item-combos">
          <Section titleDisplay="hidden" title="Item Combos">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <ItemCombStatsTable
                  columns={["winRate", "pickRate", "totalMatches"]}
                  hero={hero}
                  minRankId={effectiveMinRankId}
                  maxRankId={effectiveMaxRankId}
                  minMatches={minMatches}
                  minDate={startDate || undefined}
                  maxDate={endDate || undefined}
                  prevMinDate={prevStartDate}
                  prevMaxDate={prevEndDate}
                  gameMode={gameMode}
                  matchMode={matchMode}
                  accountIds={accountIds}
                />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>
      </Tabs>
    </PageShell>
  );
}
