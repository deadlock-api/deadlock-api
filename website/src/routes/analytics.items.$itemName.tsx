import { useQuery } from "@tanstack/react-query";
import { Link, createFileRoute, notFound, redirect, useRouter } from "@tanstack/react-router";
import type { AnalyticsHeroStats, ItemStats } from "deadlock_api_client";
import { BarChart3, Clock, Combine } from "lucide-react";
import { lazy, Suspense, useMemo } from "react";

import { EntityNotFound } from "~/components/app/EntityNotFound";
import { ITEM_SLOT_COLOR } from "~/components/domain/assets/item-slot-color";
import { ItemImage } from "~/components/domain/assets/ItemImage";
import { WpaDetails } from "~/components/domain/assets/WpaDetails";
import { CurrentPatchLink } from "~/components/domain/navigation/CurrentPatchLink";
import { ItemEffectCard } from "~/components/features/items/ItemEffectCard";
import { ItemBestHeroes, ItemPairings } from "~/components/features/items/ItemHeroBreakdown";
import { ItemUpgradePath } from "~/components/features/items/ItemUpgradePath";
import { ItemWpaByWinChance, itemWpaByWinChanceRequest } from "~/components/features/items/ItemWpaByWinChance";
import { ChartLoading } from "~/components/patterns/charts/ChartStates";
import { LinkCard } from "~/components/patterns/content/LinkCard";
import { PageShell } from "~/components/patterns/page/PageShell";
import { ProfileHeader, ProfileHeaderMedia } from "~/components/patterns/page/ProfileHeader";
import { Section } from "~/components/patterns/page/Section";
import { Panel, PanelBody, PanelHeader } from "~/components/patterns/panel/Panel";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { Badge } from "~/components/ui/badge";
import { Stat, StatGroup } from "~/components/ui/stat";
import { Tooltip, TooltipTarget } from "~/components/ui/tooltip";
import { usePeriodLists } from "~/hooks/usePeriodLists";
import { DEFAULT_DATE_FILTER, type DateFilterPreference } from "~/lib/date-filter-preference";
import { findKey } from "~/lib/find-keys";
import { formatPercent } from "~/lib/format";
import { DEFAULT_BADGES, DEFAULT_MATCH_MODE } from "~/lib/game-mode";
import { fetchItemBestHeroes, fetchItemCohort } from "~/lib/item-hero-fns";
import { isEventItem } from "~/lib/item-roster";
import { findItemBySlug, findRenamedItem, itemSlug } from "~/lib/item-slug";
import { formatPp, itemWpaRequest, WPA_GRADE_NAMES, WPA_MAX_WINDOW_DAYS, wpaSignificant } from "~/lib/item-wpa";
import { defaultPeriodLabel, defaultTemporalCoverage, defaultUnixRange, type PeriodLists } from "~/lib/period";
import { catchPrefetch, ensureCached, prefetchCached, requireOnServer } from "~/lib/prefetch-safe";
import { rankOf } from "~/lib/rank-of";
import { DEFAULT_RANK_RANGE, rankRangeLabel } from "~/lib/rank-utils";
import { datasetJsonLd, pageTitle, seo } from "~/lib/seo";
import { closestNameBySlug, findByIdSegment, slugify } from "~/lib/slug";
import { formatStatValue } from "~/lib/stat-format";
import { deltaTone, toneOf } from "~/lib/tone";
import { cn } from "~/lib/utils";
import {
  filterShopableItems,
  itemQueryOptions,
  itemUpgradesQueryOptions,
  loadPeriodLists,
} from "~/queries/asset-queries";
import { heroStatsQueryOptions } from "~/queries/hero-stats-query";
import { itemStatsQueryOptions } from "~/queries/item-stats-query";
import { itemWpaStatsQueryOptions } from "~/queries/item-wpa-query";
import { ranksQueryOptions } from "~/queries/ranks-query";

const ItemWinRateOverTime = lazy(() =>
  import("~/components/features/items/ItemWinRateOverTime").then((m) => ({ default: m.ItemWinRateOverTime })),
);

const ItemWinRateByRank = lazy(() =>
  import("~/components/features/items/ItemWinRateByRank").then((m) => ({ default: m.ItemWinRateByRank })),
);

const ItemWinRateByBuyTime = lazy(() =>
  import("~/components/features/items/ItemWinRateByBuyTime").then((m) => ({ default: m.ItemWinRateByBuyTime })),
);

const GAME_MODE = "normal" as const;

const SLOT_LABEL = { weapon: "Weapon", spirit: "Spirit", vitality: "Vitality" } as const;

// SEO title test (seo-reports/LOG.md 2026-10-27): almost every search reaching an item page is the bare item name
// ("fortitude deadlock"), so items with an odd id lead with what the item does; even ids keep the old title as the
// control group. The win rate stays in the description. Roll the winner out to every item after the verdict.
function itemTitle(itemId: number, itemName: string): string {
  if (itemId % 2 === 0) return pageTitle(`${itemName} Win Rate & Best Heroes`);
  const title = `${itemName} in Deadlock: What It Does & Best Heroes`;
  return title.length <= 60 ? title : `${itemName} in Deadlock: What It Does`;
}

// Mirrors the items page's default request so both pages share one cache entry.
function currentItemStatsParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return {
    minMatches: 10,
    heroId: null,
    ...DEFAULT_BADGES,
    minBoughtAtS: undefined,
    maxBoughtAtS: undefined,
    gameMode: GAME_MODE,
    matchMode: DEFAULT_MATCH_MODE,
    ...defaultUnixRange(lists, preference),
  };
}

function byRankItemStatsParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return {
    minMatches: 10,
    gameMode: GAME_MODE,
    matchMode: DEFAULT_MATCH_MODE,
    ...defaultUnixRange(lists, preference),
  };
}

// The denominator of every "bought" share. No `minHeroMatches` / `minHeroMatchesTotal`, not even 0: either one sends
// the request to the exact-timestamp base table while the item stats come from day-grained rollups, and right after a
// mid-day patch the shares passed 100%. Without them both come from the rollups over the same days.
function currentHeroStatsParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return {
    ...DEFAULT_BADGES,
    gameMode: GAME_MODE,
    matchMode: DEFAULT_MATCH_MODE,
    ...defaultUnixRange(lists, preference),
  };
}

/**
 * The WPA request of the page's defaults: the same as the items page's WPA column asks for, so both read one cache
 * entry. `undefined` where WPA cannot answer them.
 */
function currentItemWpaRequest(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  const params = currentItemStatsParams(lists, preference);
  const wpa = itemWpaRequest({
    minUnixTimestamp: params.minUnixTimestamp,
    maxUnixTimestamp: params.maxUnixTimestamp,
    minAverageBadge: params.minAverageBadge,
    maxAverageBadge: params.maxAverageBadge,
    heroId: null,
    minPurchases: params.minMatches,
    gameMode: params.gameMode,
    matchMode: params.matchMode,
  });
  return wpa.status === "ready" ? wpa : undefined;
}

function summarizeItemStats(
  rows: readonly ItemStats[] | undefined,
  heroRows: readonly AnalyticsHeroStats[] | undefined,
  itemId: number,
) {
  if (!rows || rows.length === 0) return null;
  const row = rows.find((r) => r.item_id === itemId);
  if (!row || row.matches === 0) return null;
  let playerMatches = 0;
  for (const hero of heroRows ?? []) playerMatches += hero.matches;
  return {
    winRate: row.wins / row.matches,
    winRateRank: rankOf(
      row.wins / row.matches,
      rows.map((r) => r.wins / r.matches),
    ),
    itemCount: rows.length,
    matches: row.matches,
    players: row.players,
    usage: playerMatches > 0 ? row.matches / playerMatches : undefined,
    avgBuyTimeS: row.avg_buy_time_s,
  };
}

export const Route = createFileRoute("/analytics/items/$itemName")({
  component: ItemDetailPage,
  loader: async ({ context: { queryClient, preferences }, params }) => {
    const [items, lists] = await Promise.all([
      ensureCached(queryClient, itemUpgradesQueryOptions),
      loadPeriodLists(queryClient),
    ]);
    const shopable = filterShopableItems(items);
    const item = findItemBySlug(shopable, params.itemName);
    if (!item) {
      // "Extra_Health", an item id or a name Valve has since changed names an item: send it to its canonical address.
      const canonical =
        findItemBySlug(shopable, slugify(params.itemName)) ??
        findByIdSegment(shopable, params.itemName) ??
        findRenamedItem(shopable, params.itemName);
      if (canonical) {
        throw redirect({
          to: "/analytics/items/$itemName",
          params: { itemName: itemSlug(canonical.name) },
          statusCode: 301,
        });
      }
      throw notFound({ data: { suggestion: closestNameBySlug(shopable, params.itemName)?.name } });
    }
    // Best heroes and pairings are computed on the server from responses too large to send, over the page's defaults.
    const breakdownRequest = {
      itemId: item.id,
      ...DEFAULT_BADGES,
      gameMode: GAME_MODE,
      matchMode: DEFAULT_MATCH_MODE,
      ...defaultUnixRange(lists, preferences.dateFilter),
    };
    const wpaRequest = currentItemWpaRequest(lists, preferences.dateFilter)?.request;
    // The WPA stat and the win chance panel; the page does not wait long for them, they then load in the browser.
    const wpaPrefetch = wpaRequest
      ? Promise.race([
          Promise.all([
            prefetchCached(queryClient, itemWpaStatsQueryOptions(wpaRequest)),
            prefetchCached(queryClient, itemWpaStatsQueryOptions(itemWpaByWinChanceRequest(wpaRequest, item.id))),
          ]),
          new Promise((resolve) => setTimeout(resolve, 3000)),
        ])
      : undefined;
    const [stats, heroStats, ranks, , bestHeroes, cohort] = await Promise.all([
      prefetchCached(queryClient, itemStatsQueryOptions(currentItemStatsParams(lists, preferences.dateFilter))),
      prefetchCached(queryClient, heroStatsQueryOptions(currentHeroStatsParams(lists, preferences.dateFilter))),
      prefetchCached(queryClient, ranksQueryOptions),
      prefetchCached(queryClient, itemQueryOptions(item.id)),
      catchPrefetch(fetchItemBestHeroes({ data: breakdownRequest })),
      catchPrefetch(fetchItemCohort({ data: breakdownRequest })),
      wpaPrefetch,
    ]);
    const summary = summarizeItemStats(
      requireOnServer(stats, "Item stats"),
      requireOnServer(heroStats, "Hero stats"),
      item.id,
    );
    return {
      itemId: item.id,
      itemName: item.name,
      slug: params.itemName,
      image: item.shop_image_webp ?? null,
      isEvent: isEventItem(item),
      tier: item.item_tier,
      slot: SLOT_LABEL[item.item_slot_type],
      slotType: item.item_slot_type,
      cost: item.cost ?? null,
      breadcrumb: item.name,
      bestHeroes,
      cohort,
      rankRange: rankRangeLabel(ranks, DEFAULT_RANK_RANGE.min, DEFAULT_RANK_RANGE.max),
      coverage: defaultTemporalCoverage(lists, preferences.dateFilter),
      summary: summary && {
        winRate: summary.winRate,
        rank: summary.winRateRank,
        itemCount: summary.itemCount,
        usage: summary.usage,
      },
    };
  },
  notFoundComponent: ({ data }) => <EntityNotFound entity="item" data={data} />,
  // Without its best heroes or pairings the page shows an error in their place. The edge cache stores no page with a
  // caching policy of its own, so it keeps its last complete copy and tries again on the next visit.
  headers: ({ loaderData }): Record<string, string> =>
    loaderData && (!loaderData.bestHeroes || !loaderData.cohort) ? { "Cache-Control": "private, no-store" } : {},
  head: ({ loaderData }) => {
    // The not-found page sets its own title and noindex; a second title and a canonical to the section came first.
    if (!loaderData) return {};
    const { itemName, slug, image, isEvent, tier, slot, rankRange, coverage, summary } = loaderData;
    const usage = summary?.usage !== undefined ? ` and shows up in ${formatPercent(summary.usage)} of builds` : "";
    const description = summary
      ? `${itemName} wins ${formatPercent(summary.winRate)} of ${rankRange} Deadlock matches (#${summary.rank} of ${summary.itemCount} items)${usage}. Best heroes, common pairings, and buy timing, updated daily.`
      : `${itemName} win rate, best heroes, common pairings, and buy timing in Deadlock. Live stats from tracked matches, updated daily.`;
    const base = seo({
      title: itemTitle(loaderData.itemId, itemName),
      description,
      path: `/analytics/items/${slug}`,
      ogImage: image ?? undefined,
      ogImageKind: image ? "thumbnail" : "card",
      jsonLd: datasetJsonLd({
        name: `Deadlock ${itemName} Win Rate & Best Heroes`,
        description: `Win rate, purchase rate, buy timing, best heroes, and common pairings for the tier ${tier} ${slot} item ${itemName} in Deadlock, calculated from tracked ${rankRange} matches and updated daily.`,
        path: `/analytics/items/${slug}`,
        keywords: ["Deadlock", itemName, "item", "win rate", "build"],
        variableMeasured: ["win rate", "purchase rate", "buy time"],
        temporalCoverage: coverage,
        apiPath: "/v1/analytics/item-stats",
      }),
    });
    // An event item is sold for a few days a year, and the game files give it no display name.
    return isEvent ? { ...base, meta: [...base.meta, { name: "robots", content: "noindex, follow" }] } : base;
  },
});

function ItemDetailPage() {
  const { preferences } = Route.useRouteContext();
  const { itemId, itemName, tier, slot, slotType, cost, rankRange, bestHeroes, cohort } = Route.useLoaderData();
  const router = useRouter();
  const lists = usePeriodLists();
  const period = defaultPeriodLabel(lists, preferences.dateFilter);
  const itemRequest = currentItemStatsParams(lists, preferences.dateFilter);
  const heroRequest = currentHeroStatsParams(lists, preferences.dateFilter);
  const statsQuery = useQuery(itemStatsQueryOptions(itemRequest));
  const heroStatsQuery = useQuery(heroStatsQueryOptions(heroRequest));
  const itemQuery = useQuery(itemQueryOptions(itemId));
  const wpaWindow = currentItemWpaRequest(lists, preferences.dateFilter);
  const wpaRequest = wpaWindow?.request;
  const wpaQuery = useQuery({ ...itemWpaStatsQueryOptions(wpaRequest ?? {}), enabled: wpaRequest !== undefined });
  const wpa = useMemo(() => {
    const rows = wpaQuery.data;
    const row = rows?.find((r) => r.item_id === itemId);
    if (!rows || !row) return undefined;
    return {
      row,
      rank: rankOf(
        row.wpa,
        rows.map((r) => r.wpa),
      ),
      itemCount: rows.length,
    };
  }, [wpaQuery.data, itemId]);

  const summary = useMemo(
    () => summarizeItemStats(statsQuery.data, heroStatsQuery.data, itemId),
    [statsQuery.data, heroStatsQuery.data, itemId],
  );
  const hasEffect = (itemQuery.data?.tooltip_sections?.length ?? 0) > 0;
  // An effect with words (an active or passive) stands beside the upgrade path; stat chips alone sit in a short row
  // above it, rather than in a tall panel that is mostly empty.
  const effectHasText = (itemQuery.data?.tooltip_sections ?? []).some((section) =>
    section.section_attributes?.some((attr) => Boolean(attr.loc_string?.trim())),
  );

  return (
    <PageShell density="content">
      <ProfileHeader
        // The shop category's color tints the header, as the shop tints its columns.
        accent={ITEM_SLOT_COLOR[slotType]}
        media={
          <ProfileHeaderMedia shape="square">
            <ItemImage itemId={itemId} title="" className="size-full" />
          </ProfileHeaderMedia>
        }
        eyebrow={
          <>
            <Badge variant="outline">{slot}</Badge>
            <Badge variant="outline">Tier {tier}</Badge>
            {cost !== null && <span className="tabular-nums">{cost.toLocaleString("en-US")} souls</span>}
            <span>
              {rankRange} · {period === "the current patch" ? <CurrentPatchLink /> : period}
            </span>
          </>
        }
        title={
          <>
            {itemName} <span className="text-muted-foreground">Stats &amp; Best Heroes</span>
          </>
        }
        description={
          summary ? (
            <>
              Players who buy {itemName} win{" "}
              <span className="font-semibold text-foreground">{formatPercent(summary.winRate)}</span> of{" "}
              {summary.matches.toLocaleString("en-US")} tracked {rankRange} matches in {period}
              {summary.usage !== undefined && <>, and it shows up in {formatPercent(summary.usage)} of all builds</>}.
              Refreshed daily from live match data.
            </>
          ) : (
            `Live win rate, purchase rate and best heroes for ${itemName} in Deadlock, from tracked ${rankRange} matches and updated daily.`
          )
        }
      >
        {summary ? (
          <StatGroup variant="plain" className="grid-cols-2 @lg:grid-cols-3 @3xl:grid-cols-5">
            <Stat
              data-find={findKey.stat("win_rate")}
              label="Win Rate"
              value={formatPercent(summary.winRate)}
              tone={toneOf(summary.winRate, 0.5)}
              sub={`#${summary.winRateRank} of ${summary.itemCount}`}
            />
            <Stat
              label="WPA"
              value={
                wpa ? (
                  <Tooltip content={<WpaDetails wpa={wpa.row} />}>
                    <TooltipTarget underline="dashed">{formatPp(wpa.row.wpa)}</TooltipTarget>
                  </Tooltip>
                ) : undefined
              }
              tone={wpa ? (wpaSignificant(wpa.row) ? deltaTone(wpa.row.wpa) : "muted") : undefined}
              sub={
                wpa ? `${WPA_GRADE_NAMES[wpa.row.grade]} · #${wpa.rank} of ${wpa.itemCount}` : "win probability added"
              }
            />
            <Stat
              data-find={findKey.stat("bought")}
              label="Bought"
              value={summary.usage !== undefined ? formatPercent(summary.usage) : undefined}
              sub={`by ${summary.players.toLocaleString("en-US")} players`}
            />
            <Stat
              data-find={findKey.stat("avg_buy_time")}
              label="Avg Buy Time"
              value={formatStatValue(summary.avgBuyTimeS, "duration")}
              sub="into the match"
            />
            <Stat
              data-find={findKey.stat("matches")}
              label="Matches"
              value={summary.matches.toLocaleString("en-US")}
              sub="tracked"
            />
          </StatGroup>
        ) : (
          (statsQuery.isError || heroStatsQuery.isError) && (
            // The summary and the sections below read these stats; a failure would otherwise leave only the header.
            <ErrorState
              variant="inline"
              title={`${itemName} stats did not load`}
              onRetry={() => void Promise.all([statsQuery.refetch(), heroStatsQuery.refetch()])}
            />
          )
        )}
      </ProfileHeader>

      <Section title={`What ${itemName} Does`}>
        <div className={cn("grid gap-4", effectHasText && "lg:grid-cols-2")}>
          {hasEffect && itemQuery.data && (
            <Panel>
              <PanelHeader title="Effect" description={`Tier ${tier} ${slot}`} />
              <PanelBody>
                <ItemEffectCard item={itemQuery.data} />
              </PanelBody>
            </Panel>
          )}
          <ItemUpgradePath itemId={itemId} request={itemRequest} rankRange={rankRange} />
        </div>
      </Section>

      <Section title={`Who Should Buy ${itemName}`} description={`${rankRange} matches`}>
        <div className="grid gap-4 lg:grid-cols-2">
          <ItemBestHeroes itemName={itemName} bestHeroes={bestHeroes} onRetry={() => void router.invalidate()} />
          <ItemPairings itemId={itemId} itemName={itemName} cohort={cohort} onRetry={() => void router.invalidate()} />
        </div>
      </Section>

      <Section
        title={`When ${itemName} Helps`}
        description={`${rankRange} matches${wpaWindow?.clamped ? ` · last ${WPA_MAX_WINDOW_DAYS} days` : ""}`}
      >
        <ItemWpaByWinChance itemId={itemId} itemName={itemName} request={wpaRequest} />
      </Section>

      <Section title={`${itemName} Win Rate Trends`}>
        <div className="grid gap-4 lg:grid-cols-2">
          <ChunkErrorBoundary>
            <Suspense
              fallback={<ChartLoading label={`${itemName} win rate over time`} size="lg" className="lg:col-span-2" />}
            >
              <ItemWinRateOverTime
                className="lg:col-span-2"
                itemId={itemId}
                itemName={itemName}
                itemRequest={itemRequest}
                heroRequest={heroRequest}
                rankRange={rankRange}
              />
            </Suspense>
          </ChunkErrorBoundary>
          <ChunkErrorBoundary>
            <Suspense fallback={<ChartLoading label={`${itemName} win rate by rank`} />}>
              <ItemWinRateByRank
                itemId={itemId}
                itemName={itemName}
                request={byRankItemStatsParams(lists, preferences.dateFilter)}
              />
            </Suspense>
          </ChunkErrorBoundary>
          <ChunkErrorBoundary>
            <Suspense fallback={<ChartLoading label={`${itemName} win rate by purchase time`} />}>
              <ItemWinRateByBuyTime itemId={itemId} itemName={itemName} request={itemRequest} />
            </Suspense>
          </ChunkErrorBoundary>
        </div>
      </Section>

      <Section title={`More ${itemName} Stats`}>
        <nav aria-label={`More ${itemName} stats`} className="@container">
          <div className="grid gap-3 @xl:grid-cols-2 @4xl:grid-cols-3">
            <LinkCard asChild size="sm" orientation="horizontal" media={<Clock />} title={`When to Buy ${itemName}`}>
              <Link to="/analytics/items/item-purchase-analysis" search={{ item_ids: itemId }} preload="intent" />
            </LinkCard>
            <LinkCard asChild size="sm" orientation="horizontal" media={<BarChart3 />} title="All Items">
              <Link to="/analytics/items" preload="intent" />
            </LinkCard>
            <LinkCard asChild size="sm" orientation="horizontal" media={<Combine />} title="Item Combos">
              <Link to="/analytics/items/combos" preload="intent" />
            </LinkCard>
          </div>
        </nav>
      </Section>
    </PageShell>
  );
}
