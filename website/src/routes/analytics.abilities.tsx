import { createFileRoute } from "@tanstack/react-router";
import { parseAsArrayOf, parseAsInteger, useQueryState, useQueryStates } from "nuqs";
import { Suspense, useMemo } from "react";

import { Filter } from "~/components/domain/filters";
import AbilityOrderTree from "~/components/features/abilities/AbilityOrderTree";
import type { TriState } from "~/components/patterns/filter-bar/TriStateSelector";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { useAccountFilter } from "~/hooks/useAccountFilter";
import { useKnownHeroId } from "~/hooks/useAssetById";
import { useDateRangeState } from "~/hooks/useDateRangeState";
import { useModeState } from "~/hooks/useModeState";
import { ALL_RANKS_BADGES, DEFAULT_MATCH_MODE, getEffectiveRankRange } from "~/lib/game-mode";
import { defaultUnixRange } from "~/lib/period";
import { prefetchCached } from "~/lib/prefetch-safe";
import { MAX_BADGE } from "~/lib/rank-utils";
import { pageTitle, seo } from "~/lib/seo";
import { abilityOrderTreeQueryOptions } from "~/queries/ability-order-query";
import { loadPeriodLists } from "~/queries/asset-queries";

const DEFAULT_HERO_ID = 2;
/** Per node of the tree: a branch with fewer matches is noise, and a season's tree for a popular hero stays near 8k nodes. */
const DEFAULT_MIN_MATCHES = 100;
/** One player's own matches rarely reach the global floor on any path: their tree shows every path they took. */
const ACCOUNT_MIN_MATCHES = 1;

export const Route = createFileRoute("/analytics/abilities")({
  component: AbilitiesPage,
  // The hero filter lives in the URL under nuqs; read it here so the loader warms the hero the page will show.
  loaderDeps: ({ search }) => {
    const heroId = (search as { hero_id?: unknown }).hero_id;
    return { heroId: typeof heroId === "number" && Number.isInteger(heroId) ? heroId : DEFAULT_HERO_ID };
  },
  loader: async ({ context: { queryClient, preferences }, deps }) => {
    const range = defaultUnixRange(await loadPeriodLists(queryClient), preferences.dateFilter);
    await prefetchCached(
      queryClient,
      abilityOrderTreeQueryOptions({
        heroId: deps.heroId,
        gameMode: "normal",
        matchMode: DEFAULT_MATCH_MODE,
        ...ALL_RANKS_BADGES,
        ...range,
        minMatches: DEFAULT_MIN_MATCHES,
      }),
    );
  },
  head: () =>
    seo({
      title: pageTitle("Deadlock Ability Point Order: Win Rates by Hero"),
      description:
        "The best ability point order for every Deadlock hero: which ability to level first and which upgrade paths win the most, by rank and patch.",
      path: "/analytics/abilities",
    }),
});

function AbilitiesPage() {
  const [heroIdParam, setHeroId] = useQueryState("hero_id", parseAsInteger.withDefault(DEFAULT_HERO_ID));
  const heroId = useKnownHeroId(heroIdParam) ?? DEFAULT_HERO_ID;
  const [minRankId, setMinRankId] = useQueryState("min_rank", parseAsInteger.withDefault(0));
  const [maxRankId, setMaxRankId] = useQueryState("max_rank", parseAsInteger.withDefault(MAX_BADGE));
  const { mode, setMode, gameMode, matchMode } = useModeState();
  const { period, startDate, endDate, handlePeriodChange, defaultPeriod } = useDateRangeState();
  const { accountId, accountIds, setAccountId } = useAccountFilter();
  // An advanced filter; its default is the minimum the loader warms, or every path of a patron's own matches.
  const defaultMinMatches = accountIds ? ACCOUNT_MIN_MATCHES : DEFAULT_MIN_MATCHES;
  const [minMatchesParam, setMinMatchesParam] = useQueryState("min_matches", parseAsInteger);
  const minMatches = minMatchesParam ?? defaultMinMatches;
  const setMinMatches = (next: number) => void setMinMatchesParam(next === defaultMinMatches ? null : next);
  // In the URL like every other filter, so a shared or reloaded link and Back keep them. One update sets both lists.
  const [items, setItems] = useQueryStates({
    include_items: parseAsArrayOf(parseAsInteger).withDefault([]),
    exclude_items: parseAsArrayOf(parseAsInteger).withDefault([]),
  });
  const itemSelections = useMemo(
    () =>
      new Map<number, TriState>([
        ...items.include_items.map((id): [number, TriState] => [id, "included"]),
        ...items.exclude_items.map((id): [number, TriState] => [id, "excluded"]),
      ]),
    [items],
  );
  const setItemSelections = (next: Map<number, TriState>) => {
    const ids = (state: TriState) => {
      const matching = [...next].filter(([, s]) => s === state).map(([id]) => id);
      return matching.length > 0 ? matching : null;
    };
    void setItems({ include_items: ids("included"), exclude_items: ids("excluded") });
  };

  const { effectiveMinRankId, effectiveMaxRankId } = getEffectiveRankRange(mode, minRankId, maxRankId);

  const includeItemIds = items.include_items;
  const excludeItemIds = items.exclude_items;

  return (
    <PageShell>
      <PageHeader
        title="Deadlock Ability Order by Hero"
        description="Explore the most common ability upgrade paths and their win rates"
      >
        <p>
          Analyze the most popular and highest win rate ability upgrade paths for every Deadlock hero. See which skill
          orders are favored at different rank brackets, and how item choices affect optimal ability leveling.
        </p>
      </PageHeader>

      <Filter.Root>
        <Filter.Account value={accountId} onValueChange={setAccountId} />
        <Filter.Hero
          value={heroId}
          defaultValue={DEFAULT_HERO_ID}
          onValueChange={(id) => {
            if (id != null) void setHeroId(id);
          }}
        />
        <Filter.ModeWithRank
          value={{ mode, rank: [minRankId, maxRankId] }}
          onValueChange={(next) => {
            if (next.mode !== mode) setMode(next.mode);
            if (next.rank[0] !== minRankId || next.rank[1] !== maxRankId) {
              void setMinRankId(next.rank[0]);
              void setMaxRankId(next.rank[1]);
            }
          }}
        />
        <Filter.Item selection="tri-state" value={itemSelections} onValueChange={setItemSelections} />
        <Filter.SeasonPatchDate value={period} onValueChange={handlePeriodChange} defaultValue={defaultPeriod} />
        <>
          <Filter.MinMatches
            value={minMatches}
            onValueChange={setMinMatches}
            min={0}
            defaultValue={defaultMinMatches}
          />
        </>
      </Filter.Root>

      <ChunkErrorBoundary>
        <Suspense fallback={<LoadingState />}>
          <AbilityOrderTree
            heroId={heroId}
            minRankId={effectiveMinRankId}
            maxRankId={effectiveMaxRankId}
            minDate={startDate}
            maxDate={endDate}
            minMatches={minMatches}
            gameMode={gameMode}
            matchMode={matchMode}
            defaultDepth={2}
            includeItemIds={includeItemIds}
            excludeItemIds={excludeItemIds}
            accountIds={accountIds}
          />
        </Suspense>
      </ChunkErrorBoundary>
    </PageShell>
  );
}
