import { lazyRouteComponent } from "@tanstack/react-router";

import { ITEM_COMBS_TO_SHOW } from "~/components/features/items/useItemCombFilters";
import { analyticsTabFromPath, ANALYTICS_VIEWS, redirectAnalyticsTab } from "~/lib/analytics-tabs";
import { enemyHeroFilter, parseEnemyParam } from "~/lib/enemy-heroes";
import { formatPercent } from "~/lib/format";
import { DEFAULT_BADGES, DEFAULT_MATCH_MODE } from "~/lib/game-mode";
import { itemWpaRequest } from "~/lib/item-wpa";
import { defaultPeriodLabel, defaultPrevUnixRange, defaultTemporalCoverage, defaultUnixRange } from "~/lib/period";
import { prefetchCached, prefetchSeed } from "~/lib/prefetch-safe";
import { datasetJsonLd, pageTitle, seo } from "~/lib/seo";
import { wilsonScoreInterval } from "~/lib/wilson";
import type { RouterContext } from "~/router";

/** The item whose win rate is most confidently high: the largest Wilson lower bound, as the table ranks confidence. */
function findWinRateLeader(
  stats: readonly { item_id: number; wins: number; matches: number }[] | undefined,
  items: readonly { id: number; name?: string | null }[] | undefined,
): { name: string; winRate: number } | null {
  if (!stats || !items) return null;
  const byItem = new Map<number, { wins: number; matches: number }>();
  for (const row of stats) {
    const acc = byItem.get(row.item_id) ?? { wins: 0, matches: 0 };
    acc.wins += row.wins;
    acc.matches += row.matches;
    byItem.set(row.item_id, acc);
  }
  let best: { name: string; winRate: number; lowerBound: number } | null = null;
  for (const [itemId, acc] of byItem) {
    if (acc.matches < 10) continue;
    const [lowerBound] = wilsonScoreInterval(acc.wins, acc.matches);
    if (best && lowerBound <= best.lowerBound) continue;
    const item = items.find((i) => i.id === itemId);
    if (item?.name) best = { name: item.name, winRate: acc.wins / acc.matches, lowerBound };
  }
  return best;
}

export const itemsPageOptions = {
  beforeLoad: redirectAnalyticsTab,
  component: lazyRouteComponent(() => import("./ItemsPage"), "ItemsPage"),
  // The hero filter lives in the URL under nuqs; read it here so the loader warms the hero the page will show.
  loaderDeps: ({ search }: { search: Record<string, unknown> }) => {
    const { hero, enemy } = search as { hero?: unknown; enemy?: unknown };
    return {
      heroId: typeof hero === "number" && Number.isInteger(hero) ? hero : null,
      enemyIds: parseEnemyParam(enemy),
    };
  },
  loader: async ({
    context: { queryClient, preferences },
    deps,
    location,
  }: {
    context: RouterContext;
    deps: { heroId: number | null; enemyIds: number[] };
    location: { pathname: string };
  }) => {
    const tab = analyticsTabFromPath("items", location.pathname);
    const [{ itemUpgradesQueryOptions, loadPeriodLists }, { itemStatsQueryOptions }, flow, combos, wpa] =
      await Promise.all([
        import("~/queries/asset-queries"),
        import("~/queries/item-stats-query"),
        import("~/queries/item-flow-query"),
        import("~/queries/item-permutation-query"),
        import("~/queries/item-wpa-query"),
      ]);
    const lists = await loadPeriodLists(queryClient);
    const range = defaultUnixRange(lists, preferences.dateFilter);
    const prevRange = defaultPrevUnixRange(lists, preferences.dateFilter);
    // The page's defaults, as the views put them into their query keys.
    const common = {
      minMatches: 10,
      heroId: deps.heroId,
      ...DEFAULT_BADGES,
      gameMode: "normal" as const,
      matchMode: DEFAULT_MATCH_MODE,
    };
    // Every view names items, and the combos trim their answer by the item list.
    const items = prefetchCached(queryClient, itemUpgradesQueryOptions);
    const coverage = defaultTemporalCoverage(lists, preferences.dateFilter);
    // The server waits for the view's data, so its HTML carries it. In the browser a tab click or a hero pick does not:
    // the view shows its own loading state instead of the navigation waiting on the API.
    const isServer = typeof window === "undefined";

    // Without a hero the designer shows only its hero chooser, which asks the API nothing.
    if (tab === "build-flow" && deps.heroId === null) return { leader: null, coverage };
    if (tab === "build-flow") {
      const flowSeed = prefetchSeed(
        queryClient,
        flow.itemFlowQueryOptions({
          heroIds: String(deps.heroId),
          gameMode: common.gameMode,
          matchMode: common.matchMode,
          minAverageBadge: common.minAverageBadge,
          maxAverageBadge: common.maxAverageBadge,
          ...range,
          minMatches: common.minMatches,
          phaseIntervalS: 600,
          phaseCount: 4,
          lockedItemIds: [],
          lockedColumns: [],
        }),
        flow.trimItemFlowForDefaultView,
      );
      // The designer's budgets and souls panel read the hero's item sales and soul curve; both answers are small, so
      // the page carries them instead of drawing skeletons until the browser asks. The keys match the designer's.
      const economy = {
        heroIds: String(deps.heroId),
        gameMode: common.gameMode,
        matchMode: common.matchMode,
        minAverageBadge: common.minAverageBadge,
        maxAverageBadge: common.maxAverageBadge,
        ...range,
      };
      const [{ playerPerformanceCurveQueryOptions }] = await Promise.all([
        import("~/queries/player-performance-curve-query"),
      ]);
      // Seeded with the fields the designer reads (the curve answer has ~100 metrics a point); the browser refetches the
      // full answers after hydration.
      const sales = prefetchSeed(queryClient, itemStatsQueryOptions(economy), (rows) =>
        rows.map(
          (row) =>
            ({
              item_id: row.item_id,
              matches: row.matches,
              sold: row.sold,
              avg_buy_time_s: row.avg_buy_time_s,
              avg_sell_time_s: row.avg_sell_time_s,
            }) as typeof row,
        ),
      );
      const curve = prefetchSeed(
        queryClient,
        playerPerformanceCurveQueryOptions({ ...economy, resolution: 0 }),
        (points) =>
          points.map((point) => ({ game_time: point.game_time, net_worth_avg: point.net_worth_avg }) as typeof point),
      );
      if (isServer) await Promise.all([flowSeed, sales, curve]);
      return { leader: null, coverage };
    }
    if (tab === "item-combos") {
      const combosQuery = { ...common, combSize: 2 };
      const shopable = items.then(combos.shopableItemIds);
      const current = prefetchSeed(
        queryClient,
        combos.itemPermutationStatsQueryOptions({ ...combosQuery, ...range }),
        async (rows) => combos.trimItemCombosForView(rows, await shopable, { count: ITEM_COMBS_TO_SHOW[0] }),
      );
      const previous = prefetchSeed(
        queryClient,
        combos.itemPermutationStatsQueryOptions({ ...combosQuery, ...prevRange }),
        async (rows) => combos.trimItemCombosForView(rows, await shopable, { combos: (await current) ?? [] }),
      );
      // The previous period spans many months and took 39 s on a cold API: the page does not wait that long for its
      // deltas, which the browser then loads as it did before.
      if (isServer) {
        await Promise.all([current, Promise.race([previous, new Promise((resolve) => setTimeout(resolve, 3000))])]);
      }
      return { leader: null, coverage };
    }
    if (tab === "item-purchase-analysis") {
      // With no item picked the view shows its prompt and reads nothing but the item list.
      await items;
      return { leader: null, coverage };
    }

    const itemStatsQuery = {
      ...common,
      ...enemyHeroFilter(deps.enemyIds),
      minBoughtAtS: undefined,
      maxBoughtAtS: undefined,
    };
    const overall = Promise.all([
      prefetchCached(queryClient, itemStatsQueryOptions({ ...itemStatsQuery, ...range })),
      prefetchCached(
        queryClient,
        itemStatsQueryOptions({
          ...itemStatsQuery,
          ...prevRange,
        }),
      ),
    ]);
    // The table's WPA column, keyed as the table asks for it. The page does not wait long for it: the column then fills in
    // the browser.
    const wpaRequest = itemWpaRequest({
      ...range,
      minAverageBadge: common.minAverageBadge,
      maxAverageBadge: common.maxAverageBadge,
      heroId: deps.heroId,
      enemyCount: deps.enemyIds.length,
      itemFilterCount: 0,
      gameMode: common.gameMode,
      matchMode: common.matchMode,
    });
    const wpaStats =
      wpaRequest.status === "ready"
        ? prefetchCached(queryClient, wpa.itemWpaStatsQueryOptions(wpaRequest.request))
        : Promise.resolve(undefined);
    if (!isServer) return { leader: null, coverage };
    const [[stats]] = await Promise.all([
      overall,
      Promise.race([wpaStats, new Promise((resolve) => setTimeout(resolve, 3000))]),
    ]);
    // The description names the leader of the whole period, which a hero-filtered table would misrepresent.
    return {
      leader: deps.heroId === null && deps.enemyIds.length === 0 ? findWinRateLeader(stats, await items) : null,
      period: defaultPeriodLabel(lists, preferences.dateFilter),
      coverage,
    };
  },
  head: ({
    loaderData,
    match,
  }: {
    loaderData?: { leader: { name: string; winRate: number } | null; period?: string; coverage?: string };
    match: { pathname: string };
  }) => {
    const tab = analyticsTabFromPath("items", match.pathname);
    const view = ANALYTICS_VIEWS.items[tab];
    // The leader is the win-rate table's headline; the other views are about something else.
    const leader = tab === "item-stats" ? loaderData?.leader : null;
    // Named as the table's default period: the season, or the patch when the visitor prefers patches.
    const when = loaderData?.period === "this season" ? "this season" : "this patch";
    const lead = leader ? ` Most reliable ${when}: ${leader.name}, ${formatPercent(leader.winRate)}.` : "";
    const path = match.pathname.replace(/\/$/, "");
    const base = seo({
      title: pageTitle(view.title),
      description: view.description + lead,
      path,
      jsonLd: datasetJsonLd({
        name: view.title,
        description: view.description,
        path,
        keywords: ["Deadlock", "item win rates", "build stats", "item combos"],
        variableMeasured: ["win rate", "pick rate", "matches played"],
        apiPath: "/v1/analytics/item-stats",
        // The loader's default range feeds the win-rate table only; the other views pick their own windows.
        temporalCoverage: tab === "item-stats" ? loaderData?.coverage : undefined,
      }),
    });
    return view.noindex ? { ...base, meta: [...base.meta, { name: "robots", content: "noindex, follow" }] } : base;
  },
};
