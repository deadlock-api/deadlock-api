import type { AnalyticsApiGameStatsRequest } from "deadlock_api_client";
import { parseAsInteger, parseAsStringLiteral, useQueryState } from "nuqs";
import { Suspense } from "react";

import { Filter } from "~/components/domain/filters";
import GamesOverview from "~/components/features/games/GamesOverview";
import { GameTimeBucketField, StatSelector } from "~/components/features/games/StatSelector";
import { ResponsiveTab, ResponsiveTabsList } from "~/components/patterns/navigation/ResponsiveTabsList";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { Section } from "~/components/patterns/page/Section";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Tabs, TabsContent } from "~/components/ui/tabs";
import { useAccountFilter } from "~/hooks/useAccountFilter";
import { useAnalyticsTab } from "~/hooks/useAnalyticsTab";
import { useDateRangeState } from "~/hooks/useDateRangeState";
import { useModeState } from "~/hooks/useModeState";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { analyticsTabPath, ANALYTICS_VIEWS, type AnalyticsTab } from "~/lib/analytics-tabs";
import { getEffectiveRankRange } from "~/lib/game-mode";
import { ALL_STAT_KEYS, getFilteredCategories, isGameStatKey } from "~/lib/game-stat-definitions";
import { MAX_BADGE } from "~/lib/rank-utils";

import { BuffsTab, CombatTab, EconomyTab, GamesByRankChart, GamesOverTimeChart, preloadGamesView } from "./games-views";

const STREET_BRAWL_ONLY = ["street_brawl"] as const;

/** A view's code starts loading when its tab is pointed at or focused, before the click. */
function preloadOnIntent(tab: AnalyticsTab<"games">) {
  const preload = () => void preloadGamesView(tab);
  return { onPointerEnter: preload, onFocus: preload };
}

/**
 * The games analytics page with its six views, one component for all of their routes, so a tab click keeps the page
 * mounted. The views other than the overview are lazy; the route loader preloads the requested one on the server, so
 * the HTML carries its numbers rather than its loading state.
 */
export function Games() {
  const [tab, setTab] = useAnalyticsTab("games");
  const { mode, setMode, gameMode, matchMode } = useModeState();
  const isStreetBrawl = mode === "street_brawl";
  const [minRankId, setMinRankId] = useQueryState("min_rank", parseAsInteger.withDefault(0));
  const [maxRankId, setMaxRankId] = useQueryState("max_rank", parseAsInteger.withDefault(MAX_BADGE));
  const { period, startDate, endDate, prevStartDate, prevEndDate, handlePeriodChange, defaultPeriod } =
    useDateRangeState();
  const { accountId, accountIds, setAccountId } = useAccountFilter();
  const [minDurationS, setMinDurationS] = useQueryState("min_duration_s", parseAsInteger);
  const [maxDurationS, setMaxDurationS] = useQueryState("max_duration_s", parseAsInteger);
  const [chosenStat, setStat] = useQueryState("stat", parseAsStringLiteral(ALL_STAT_KEYS).withDefault("avg_kills"));
  // Street Brawl hides some metrics (no mid boss, no economy breakdown): one chosen in another mode would plot a flat
  // zero line under a picker that does not list it. The URL keeps the choice for when the mode changes back.
  const chooseStat = async (next: string) => {
    if (isGameStatKey(next)) await setStat(next);
  };
  const stat = getFilteredCategories(isStreetBrawl).some((category) => category.stats.some((s) => s.key === chosenStat))
    ? chosenStat
    : "avg_kills";
  const [timeBucket, setTimeBucket] = useQueryState(
    "time_bucket",
    parseAsStringLiteral(["start_time_day", "start_time_week", "start_time_month"] as const).withDefault(
      "start_time_day",
    ),
  );

  const { effectiveMinRankId, effectiveMaxRankId } = getEffectiveRankRange(mode, minRankId, maxRankId);
  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(startDate, endDate);
  const { minUnixTimestamp: prevMinUnix, maxUnixTimestamp: prevMaxUnix } = useNormalizedTimeRange(
    prevStartDate,
    prevEndDate,
  );

  const baseParams: AnalyticsApiGameStatsRequest = {
    gameMode,
    matchMode,
    minUnixTimestamp: minUnixTimestamp ?? 0,
    maxUnixTimestamp,
    minDurationS: minDurationS ?? undefined,
    maxDurationS: maxDurationS ?? undefined,
    minAverageBadge: effectiveMinRankId,
    maxAverageBadge: effectiveMaxRankId,
    accountIds,
  };

  const prevParams: AnalyticsApiGameStatsRequest | null =
    prevStartDate && prevEndDate && prevMinUnix != null && prevMaxUnix != null
      ? {
          ...baseParams,
          minUnixTimestamp: prevMinUnix,
          maxUnixTimestamp: prevMaxUnix,
        }
      : null;

  return (
    <PageShell>
      <PageHeader title={ANALYTICS_VIEWS.games[tab].heading} description={ANALYTICS_VIEWS.games[tab].summary}>
        <p>
          Track Deadlock match trends including average kills, deaths, game duration, and more. View stats over time,
          compare across ranks, and spot meta shifts as patches roll out.
        </p>
      </PageHeader>

      <Tabs value={tab ?? undefined} onValueChange={(value) => setTab(value as typeof tab)} className="w-full gap-3">
        <ResponsiveTabsList aria-label="Game stats sections">
          <ResponsiveTab value="overview" href={analyticsTabPath("games", "overview")}>
            Overview
          </ResponsiveTab>
          <ResponsiveTab
            value="over-time"
            href={analyticsTabPath("games", "over-time")}
            {...preloadOnIntent("over-time")}
          >
            Over Time
          </ResponsiveTab>
          <ResponsiveTab value="by-rank" href={analyticsTabPath("games", "by-rank")} {...preloadOnIntent("by-rank")}>
            By Rank
          </ResponsiveTab>
          <ResponsiveTab value="economy" href={analyticsTabPath("games", "economy")} {...preloadOnIntent("economy")}>
            Economy
          </ResponsiveTab>
          <ResponsiveTab value="combat" href={analyticsTabPath("games", "combat")} {...preloadOnIntent("combat")}>
            Combat
          </ResponsiveTab>
          <ResponsiveTab value="buffs" href={analyticsTabPath("games", "buffs")} {...preloadOnIntent("buffs")}>
            Buffs
          </ResponsiveTab>
        </ResponsiveTabsList>

        <Filter.Root>
          <Filter.Account value={accountId} onValueChange={setAccountId} />
          <Filter.ModeWithRank
            // Street Brawl has no soul economy (fixed soul grants per round), so the Economy tab cannot select it.
            disabledModes={tab === "economy" ? STREET_BRAWL_ONLY : undefined}
            value={{ mode, rank: [minRankId, maxRankId] }}
            onValueChange={(next) => {
              if (next.mode !== mode) setMode(next.mode);
              if (next.rank[0] !== minRankId || next.rank[1] !== maxRankId) {
                void setMinRankId(next.rank[0]);
                void setMaxRankId(next.rank[1]);
              }
            }}
          />
          <Filter.MatchDuration
            value={[minDurationS ?? undefined, maxDurationS ?? undefined]}
            onValueChange={([min, max]) => {
              void setMinDurationS(min ?? null);
              void setMaxDurationS(max ?? null);
            }}
          />
          <Filter.SeasonPatchDate value={period} onValueChange={handlePeriodChange} defaultValue={defaultPeriod} />
          {(tab === "over-time" || tab === "by-rank") && (
            <StatSelector value={stat} onChange={chooseStat} isStreetBrawl={isStreetBrawl} />
          )}
          {tab === "over-time" && (
            <GameTimeBucketField value={timeBucket} onValueChange={(b) => setTimeBucket(b as typeof timeBucket)} />
          )}
        </Filter.Root>

        <TabsContent value="overview">
          <ChunkErrorBoundary>
            <Suspense fallback={<LoadingState />}>
              <GamesOverview params={baseParams} prevParams={prevParams} isStreetBrawl={isStreetBrawl} />
            </Suspense>
          </ChunkErrorBoundary>
        </TabsContent>

        <TabsContent value="over-time">
          <Section titleDisplay="hidden" title="Match Trends Over Time">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <GamesOverTimeChart params={baseParams} stat={stat} timeBucket={timeBucket} />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>

        <TabsContent value="by-rank">
          <Section titleDisplay="hidden" title="Match Stats by Rank">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <GamesByRankChart params={baseParams} stat={stat} />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>

        <TabsContent value="economy">
          <Section titleDisplay="hidden" title="Soul Economy">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <EconomyTab params={baseParams} isStreetBrawl={isStreetBrawl} />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>

        <TabsContent value="combat">
          <Section titleDisplay="hidden" title="Damage, Kills and Healing">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <CombatTab params={baseParams} />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>

        <TabsContent value="buffs">
          <Section titleDisplay="hidden" title="Permanent Buffs">
            <ChunkErrorBoundary>
              <Suspense fallback={<LoadingState />}>
                <BuffsTab params={baseParams} />
              </Suspense>
            </ChunkErrorBoundary>
          </Section>
        </TabsContent>
      </Tabs>
    </PageShell>
  );
}
