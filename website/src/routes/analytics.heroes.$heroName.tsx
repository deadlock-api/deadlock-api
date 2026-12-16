import { useQuery } from "@tanstack/react-query";
import { Link, createFileRoute, notFound, redirect, useRouter } from "@tanstack/react-router";
import type { AnalyticsHeroStats } from "deadlock_api_client";
import {
  Hammer,
  ListOrdered,
  type LucideIcon,
  Map,
  Medal,
  ShoppingBag,
  Swords,
  Trophy,
  Users,
  UsersRound,
} from "lucide-react";
import { lazy, Suspense, useMemo, useState } from "react";

import { EntityNotFound } from "~/components/app/EntityNotFound";
import { HeroImage } from "~/components/domain/assets/HeroImage";
import { HeroSkillOrder, skillPathMinMatches } from "~/components/domain/graph/HeroSkillOrder";
import { CurrentPatchLink } from "~/components/domain/navigation/CurrentPatchLink";
import { HeroImbueTargets } from "~/components/features/heroes/HeroImbueTargets";
import { HeroMatchupDetailsStatsTable } from "~/components/features/heroes/HeroMatchupDetailsStatsTable";
import { HeroMatchupSummary } from "~/components/features/heroes/HeroMatchupSummary";
import { HeroPreRelease } from "~/components/features/heroes/HeroPreRelease";
import { HeroTopBuilds, TOP_BUILDS_MIN_MATCHES, topBuildIds } from "~/components/features/heroes/HeroTopBuilds";
import { heroItemWpaRequest, HeroTopItems } from "~/components/features/heroes/HeroTopItems";
import { ChartLoading } from "~/components/patterns/charts/ChartStates";
import { LinkCard } from "~/components/patterns/content/LinkCard";
import { PageShell } from "~/components/patterns/page/PageShell";
import { ProfileHeader, ProfileHeaderMedia } from "~/components/patterns/page/ProfileHeader";
import { Section } from "~/components/patterns/page/Section";
import { Panel, PanelHeader } from "~/components/patterns/panel/Panel";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { Badge } from "~/components/ui/badge";
import { Pips } from "~/components/ui/pips";
import { Inline } from "~/components/ui/stack";
import { Stat, StatGroup } from "~/components/ui/stat";
import { usePeriodLists } from "~/hooks/usePeriodLists";
import { computeBanRates } from "~/lib/ban-rate";
import { getPickrateMultiplier } from "~/lib/constants";
import { DEFAULT_DATE_FILTER, type DateFilterPreference } from "~/lib/date-filter-preference";
import { findKey } from "~/lib/find-keys";
import { formatPercent } from "~/lib/format";
import { DEFAULT_BADGES, DEFAULT_MATCH_MODE } from "~/lib/game-mode";
import { fetchHeroMatchups, type HeroMatchupsRequest } from "~/lib/hero-matchup-fns";
import { heroPickRate } from "~/lib/hero-pick-rate";
import { isPreReleaseHero } from "~/lib/hero-roster";
import { findHeroBySlug, heroSlug } from "~/lib/hero-slug";
import {
  defaultPeriodLabel,
  defaultPrevUnixRange,
  defaultTemporalCoverage,
  defaultUnixRange,
  type PeriodLists,
} from "~/lib/period";
import { catchPrefetch, ensureCached, prefetchCached, requireOnServer } from "~/lib/prefetch-safe";
import { rankOf } from "~/lib/rank-of";
import { DEFAULT_RANK_RANGE, rankRangeLabel } from "~/lib/rank-utils";
import { datasetJsonLd, pageTitle, seo } from "~/lib/seo";
import { closestNameBySlug, findByIdSegment, slugify } from "~/lib/slug";
import { computeSwapRates } from "~/lib/swap-rate";
import { toneOf } from "~/lib/tone";
import { abilityOrderTreeQueryOptions } from "~/queries/ability-order-query";
import {
  abilitiesQueryOptions,
  filterPlayableHeroes,
  heroesQueryOptions,
  itemUpgradesQueryOptions,
  loadPeriodLists,
} from "~/queries/asset-queries";
import { heroBanStatsQueryOptions } from "~/queries/hero-ban-stats-query";
import {
  type HeroBuildStatsParams,
  heroBuildMetaQueryOptions,
  heroBuildStatsQueryOptions,
} from "~/queries/hero-build-stats-query";
import { heroStatsQueryOptions } from "~/queries/hero-stats-query";
import { heroSwapStatsQueryOptions } from "~/queries/hero-swap-stats-query";
import { itemStatsQueryOptions } from "~/queries/item-stats-query";
import { itemWpaStatsQueryOptions } from "~/queries/item-wpa-query";
import { ranksQueryOptions } from "~/queries/ranks-query";

const HeroSoulsByTime = lazy(() =>
  import("~/components/features/heroes/HeroSoulsByTime").then((m) => ({ default: m.HeroSoulsByTime })),
);

const HeroWinRateByDuration = lazy(() =>
  import("~/components/features/heroes/HeroWinRateByDuration").then((m) => ({ default: m.HeroWinRateByDuration })),
);

const HeroWinRateOverTime = lazy(() =>
  import("~/components/features/heroes/HeroWinRateOverTime").then((m) => ({ default: m.HeroWinRateOverTime })),
);

const HeroWinRateByRank = lazy(() =>
  import("~/components/features/heroes/HeroWinRateByRank").then((m) => ({ default: m.HeroWinRateByRank })),
);

const GAME_MODE = "normal" as const;

// No `minHeroMatches` / `minHeroMatchesTotal`, not even 0: either one sends the request to the exact-timestamp base
// table, while item stats come from day-grained rollups that start at midnight. Right after a mid-day patch the item
// counts then cover hours the hero counts do not, and "bought in X% of matches" passed 100%. Without them both come
// from the rollups over the same days.
function currentStatsParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return {
    ...DEFAULT_BADGES,
    gameMode: GAME_MODE,
    matchMode: DEFAULT_MATCH_MODE,
    ...defaultUnixRange(lists, preference),
  };
}

function byRankStatsParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return {
    gameMode: GAME_MODE,
    matchMode: DEFAULT_MATCH_MODE,
    ...defaultUnixRange(lists, preference),
  };
}

function currentItemStatsParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return { minMatches: 10, ...currentStatsParams(lists, preference) };
}

function currentAbilityOrderParams(
  lists: PeriodLists,
  heroMatches: number,
  preference: DateFilterPreference = DEFAULT_DATE_FILTER,
) {
  return { minMatches: Math.max(20, skillPathMinMatches(heroMatches)), ...currentStatsParams(lists, preference) };
}

/** The hero's published builds as the Build Stats page counts them by default, so both read one cache entry. */
function currentBuildParams(
  heroId: number,
  lists: PeriodLists,
  preference: DateFilterPreference = DEFAULT_DATE_FILTER,
): HeroBuildStatsParams {
  return {
    heroId,
    matchMode: DEFAULT_MATCH_MODE,
    ...DEFAULT_BADGES,
    ...defaultUnixRange(lists, preference),
    minMatches: TOP_BUILDS_MIN_MATCHES,
  };
}

function currentBanParams(lists: PeriodLists, preference: DateFilterPreference = DEFAULT_DATE_FILTER) {
  return {
    matchMode: DEFAULT_MATCH_MODE,
    ...DEFAULT_BADGES,
    ...defaultUnixRange(lists, preference),
  };
}

function matchupsRequest(
  heroId: number,
  lists: PeriodLists,
  preference: DateFilterPreference = DEFAULT_DATE_FILTER,
): HeroMatchupsRequest {
  const prev = defaultPrevUnixRange(lists, preference);
  return {
    heroId,
    ...DEFAULT_BADGES,
    ...defaultUnixRange(lists, preference),
    prevMinUnixTimestamp: prev.minUnixTimestamp,
    prevMaxUnixTimestamp: prev.maxUnixTimestamp,
    gameMode: GAME_MODE,
    matchMode: DEFAULT_MATCH_MODE,
  };
}

function summarizeHeroStats(rows: readonly AnalyticsHeroStats[] | undefined, heroId: number) {
  if (!rows || rows.length === 0) return null;
  const row = rows.find((r) => r.hero_id === heroId);
  if (!row || row.matches === 0) return null;
  const played = rows.filter((r) => r.matches > 0);
  const multiplier = getPickrateMultiplier(GAME_MODE);
  return {
    winRate: row.wins / row.matches,
    pickRate: heroPickRate(row, multiplier),
    matches: row.matches,
    heroCount: played.length,
    winRateRank: rankOf(
      row.wins / row.matches,
      played.map((r) => r.wins / r.matches),
    ),
    // By rate, not matches: a hero out for part of the range has fewer matches at the same rate.
    pickRateRank: rankOf(
      heroPickRate(row, multiplier),
      played.map((r) => heroPickRate(r, multiplier)),
    ),
  };
}

export const Route = createFileRoute("/analytics/heroes/$heroName")({
  component: HeroPage,
  loader: async ({ context: { queryClient, preferences }, params }) => {
    const [heroes, lists] = await Promise.all([
      ensureCached(queryClient, heroesQueryOptions),
      loadPeriodLists(queryClient),
    ]);
    const playable = filterPlayableHeroes(heroes);
    const hero = findHeroBySlug(playable, params.heroName);
    if (!hero) {
      const upcoming = heroes.filter(isPreReleaseHero);
      const announced = findHeroBySlug(upcoming, params.heroName);
      // An announced hero gets its page before its first match: the address the stats will live at from release on.
      if (announced) {
        const color = announced.colors?.style ?? announced.colors?.ui;
        return {
          kind: "pre-release" as const,
          heroId: announced.id,
          heroName: announced.name,
          accent: color ? `rgb(${color.join(" ")})` : undefined,
          complexity: announced.complexity,
          tags: announced.tags ?? [],
          slug: params.heroName,
          cardImage: announced.images.top_bar_vertical_image_webp ?? announced.images.top_bar_vertical_image ?? null,
          breadcrumb: announced.name,
          upcoming: upcoming.filter((other) => other.id !== announced.id).map(({ id, name }) => ({ id, name })),
        };
      }
      // "Haze", "grey_talon" or its id "15" name a hero: send them to its canonical address.
      const known = [...playable, ...upcoming];
      const canonical = findHeroBySlug(known, slugify(params.heroName)) ?? findByIdSegment(known, params.heroName);
      if (canonical) {
        throw redirect({
          to: "/analytics/heroes/$heroName",
          params: { heroName: heroSlug(canonical.name) },
          statusCode: 301,
        });
      }
      throw notFound({ data: { suggestion: closestNameBySlug(playable, params.heroName)?.name } });
    }
    const statsPrefetch = prefetchCached(
      queryClient,
      heroStatsQueryOptions(currentStatsParams(lists, preferences.dateFilter)),
    );
    // The skill order's request scales with the hero's match count, so it waits for the stats. Prefetched, the server
    // HTML has the order instead of its loading state.
    const skillOrderPrefetch = statsPrefetch.then((rows) => {
      const heroMatches = rows?.find((row) => row.hero_id === hero.id)?.matches;
      if (!heroMatches) return undefined;
      return Promise.all([
        prefetchCached(queryClient, abilitiesQueryOptions),
        prefetchCached(
          queryClient,
          abilityOrderTreeQueryOptions({
            ...currentAbilityOrderParams(lists, heroMatches, preferences.dateFilter),
            heroId: hero.id,
          }),
        ),
      ]);
    });
    // The build names are what a build search looks for: the server waits for the top builds' names too.
    const buildsPrefetch = prefetchCached(
      queryClient,
      heroBuildStatsQueryOptions(currentBuildParams(hero.id, lists, preferences.dateFilter)),
    ).then((rows) => {
      const ids = rows ? topBuildIds(rows) : [];
      return ids.length > 0 ? prefetchCached(queryClient, heroBuildMetaQueryOptions(hero.id, ids)) : undefined;
    });
    const heroItemWpa = heroItemWpaRequest(currentItemStatsParams(lists, preferences.dateFilter), hero.id);
    const heroItemWpaPrefetch =
      heroItemWpa.status === "ready"
        ? prefetchCached(queryClient, itemWpaStatsQueryOptions(heroItemWpa.request))
        : Promise.resolve(undefined);
    const [stats, ranks, , , , matchups] = await Promise.all([
      statsPrefetch,
      prefetchCached(queryClient, ranksQueryOptions),
      prefetchCached(queryClient, heroBanStatsQueryOptions(currentBanParams(lists, preferences.dateFilter))),
      prefetchCached(
        queryClient,
        itemStatsQueryOptions({ ...currentItemStatsParams(lists, preferences.dateFilter), heroId: hero.id }),
      ),
      prefetchCached(queryClient, itemUpgradesQueryOptions),
      catchPrefetch(fetchHeroMatchups({ data: matchupsRequest(hero.id, lists, preferences.dateFilter) })),
      // Swaps come from the same demos as bans, so they take the ban filters.
      prefetchCached(queryClient, heroSwapStatsQueryOptions(currentBanParams(lists, preferences.dateFilter))),
      skillOrderPrefetch,
      buildsPrefetch,
      // The top items' WPA; the page does not wait long for it, the panel then fills it in the browser.
      Promise.race([heroItemWpaPrefetch, new Promise((resolve) => setTimeout(resolve, 3000))]),
    ]);
    const cardImage = hero.images.hero_card_critical_webp ?? hero.images.icon_hero_card_webp ?? null;
    const summary = summarizeHeroStats(requireOnServer(stats, "Hero stats"), hero.id);
    const color = hero.colors?.style ?? hero.colors?.ui;
    return {
      kind: "live" as const,
      heroId: hero.id,
      heroName: hero.name,
      // The hero's own color tints its header; a data color, so it is passed to the component built for it.
      accent: color ? `rgb(${color.join(" ")})` : undefined,
      heroType: hero.hero_type ?? null,
      complexity: hero.complexity,
      slug: params.heroName,
      cardImage,
      breadcrumb: hero.name,
      matchups,
      rankRange: rankRangeLabel(ranks, DEFAULT_RANK_RANGE.min, DEFAULT_RANK_RANGE.max),
      coverage: defaultTemporalCoverage(lists, preferences.dateFilter),
      summary: summary && {
        winRate: summary.winRate,
        pickRate: summary.pickRate,
        rank: summary.winRateRank,
        heroCount: summary.heroCount,
      },
    };
  },
  notFoundComponent: ({ data }) => <EntityNotFound entity="hero" data={data} />,
  head: ({ loaderData }) => {
    // The not-found page sets its own title and noindex; a second title and a canonical to the section came first.
    if (!loaderData) return {};
    if (loaderData.kind === "pre-release") {
      const { heroName, slug, cardImage } = loaderData;
      return seo({
        title: pageTitle(`${heroName} Deadlock Stats & Builds`),
        description: `${heroName} is an upcoming Deadlock hero, still in pre-release. Win rate, pick rate, best builds, and counters for ${heroName} go live here as soon as the hero enters matchmaking.`,
        path: `/analytics/heroes/${slug}`,
        ogImage: cardImage ?? undefined,
        ogImageKind: cardImage ? "thumbnail" : "card",
      });
    }
    const { heroName, slug, cardImage, rankRange, coverage, summary } = loaderData;
    const description = summary
      ? `${heroName} holds a ${formatPercent(summary.winRate)} win rate (#${summary.rank} of ${summary.heroCount} heroes) and a ${formatPercent(summary.pickRate)} pick rate in ${rankRange} Deadlock matches. Live matchups, synergies, and counters, updated daily.`
      : `${heroName} win rate, pick rate, best items, and matchups in Deadlock. Live stats from tracked matches, updated daily.`;
    return seo({
      title: pageTitle(`${heroName} Win Rate & Pick Rate`),
      description,
      path: `/analytics/heroes/${slug}`,
      ogImage: cardImage ?? undefined,
      ogImageKind: cardImage ? "thumbnail" : "card",
      jsonLd: datasetJsonLd({
        name: `Deadlock ${heroName} Win Rate & Pick Rate`,
        description: `Win rate, pick rate, ban rate, and matchup statistics for ${heroName} in Deadlock, calculated from tracked ${rankRange} matches and updated daily.`,
        path: `/analytics/heroes/${slug}`,
        keywords: ["Deadlock", heroName, "win rate", "pick rate", "matchups"],
        variableMeasured: ["win rate", "pick rate", "ban rate", "matchup win rate"],
        temporalCoverage: coverage,
        apiPath: "/v1/analytics/hero-stats",
      }),
    });
  },
});

function HeroLinkCard({
  to,
  search,
  icon: Icon,
  title,
  description,
}: {
  to:
    | "/analytics/heroes/tier-list"
    | "/analytics/heroes/matchup-details"
    | "/analytics/heroes/combos"
    | "/analytics/builds"
    | "/analytics/items"
    | "/analytics/abilities"
    | "/community/leaderboard"
    | "/analytics/players"
    | "/community/heatmap";
  search: Record<string, number>;
  icon: LucideIcon;
  title: string;
  description: string;
}) {
  return (
    <LinkCard asChild size="sm" orientation="horizontal" media={<Icon />} title={title} description={description}>
      <Link to={to} search={search} preload="intent" />
    </LinkCard>
  );
}

const HERO_TYPE_LABEL = {
  assassin: "Assassin",
  brawler: "Brawler",
  healer: "Healer",
  marksman: "Marksman",
  mystic: "Mystic",
} as const;
const MAX_COMPLEXITY = 3;

function HeroPage() {
  const data = Route.useLoaderData();
  return data.kind === "pre-release" ? <HeroPreRelease {...data} /> : <HeroDetailPage />;
}

function HeroDetailPage() {
  const { preferences } = Route.useRouteContext();
  const data = Route.useLoaderData();
  // HeroPage renders this page only for a live hero.
  if (data.kind !== "live") throw new Error(`${data.heroName} is not released yet`);
  const { heroId, heroName, rankRange, matchups, accent, heroType, complexity } = data;
  const router = useRouter();
  const retryMatchups = () => void router.invalidate();
  const lists = usePeriodLists();
  const period = defaultPeriodLabel(lists, preferences.dateFilter);
  const statsQuery = useQuery(heroStatsQueryOptions(currentStatsParams(lists, preferences.dateFilter)));
  const banQuery = useQuery(heroBanStatsQueryOptions(currentBanParams(lists, preferences.dateFilter)));
  const swapQuery = useQuery(heroSwapStatsQueryOptions(currentBanParams(lists, preferences.dateFilter)));

  const summary = useMemo(() => {
    const base = summarizeHeroStats(statsQuery.data, heroId);
    if (!base) return null;
    const banRates = banQuery.data ? computeBanRates(banQuery.data) : undefined;
    const banRate = banRates?.get(heroId);
    const banRateRank = banRate !== undefined && banRates ? rankOf(banRate, [...banRates.values()]) : undefined;
    const swapRates = swapQuery.data ? computeSwapRates(swapQuery.data) : undefined;
    const swap = swapRates?.get(heroId);
    const swapAwayRank =
      swap && swapRates
        ? rankOf(
            swap.swapAwayRate,
            [...swapRates.values()].map((s) => s.swapAwayRate),
          )
        : undefined;
    // Ranked among the heroes with ban data, so "of N" counts those, not the heroes played (they can differ).
    return {
      ...base,
      banRate,
      banRateRank,
      banHeroCount: banRates?.size,
      swap: swap && swap.matches > 0 ? swap : undefined,
      swapAwayRank,
      swapHeroCount: swapRates?.size,
    };
  }, [statsQuery.data, banQuery.data, swapQuery.data, heroId]);

  const [matchupsExpanded, setMatchupsExpanded] = useState(false);

  const rankLabel = (rank: number | undefined, total?: number) =>
    summary && rank !== undefined ? `#${rank} of ${total ?? summary.heroCount}` : undefined;

  return (
    <PageShell density="content">
      <ProfileHeader
        accent={accent}
        media={
          <ProfileHeaderMedia shape="portrait">
            <HeroImage heroId={heroId} art="portrait" title="" className="size-full" />
          </ProfileHeaderMedia>
        }
        eyebrow={
          <>
            {heroType && <Badge variant="outline">{HERO_TYPE_LABEL[heroType]}</Badge>}
            {complexity > 0 && (
              <Inline gap={1.5} align="center">
                Complexity
                <Pips value={complexity} max={MAX_COMPLEXITY} label={`Complexity ${complexity} of ${MAX_COMPLEXITY}`} />
              </Inline>
            )}
            <span>
              {rankRange} · {period === "the current patch" ? <CurrentPatchLink /> : period}
            </span>
          </>
        }
        title={
          <>
            {heroName} <span className="text-muted-foreground">Stats &amp; Builds</span>
          </>
        }
        description={
          summary ? (
            <>
              {heroName} wins <span className="font-semibold text-foreground">{formatPercent(summary.winRate)}</span> of{" "}
              {summary.matches.toLocaleString("en-US")} tracked {rankRange} matches in {period}. Best items, skill
              order, matchups and trends below, refreshed daily from live match data.
            </>
          ) : (
            `Live win rate, pick rate, builds and matchups for ${heroName} in Deadlock, from tracked ${rankRange} matches and updated daily.`
          )
        }
      >
        {summary ? (
          <StatGroup variant="plain" className="grid-cols-2 @lg:grid-cols-3 @4xl:grid-cols-6">
            <Stat
              data-find={findKey.stat("win_rate")}
              label="Win Rate"
              value={formatPercent(summary.winRate)}
              tone={toneOf(summary.winRate, 0.5)}
              sub={rankLabel(summary.winRateRank)}
            />
            <Stat
              data-find={findKey.stat("pick_rate")}
              label="Pick Rate"
              value={formatPercent(summary.pickRate)}
              sub={rankLabel(summary.pickRateRank)}
            />
            <Stat
              data-find={findKey.stat("ban_rate")}
              label="Ban Rate"
              value={summary.banRate !== undefined ? formatPercent(summary.banRate) : undefined}
              sub={rankLabel(summary.banRateRank, summary.banHeroCount)}
            />
            <Stat
              data-find={findKey.stat("swap_in_rate")}
              label="Swapped In"
              value={summary.swap ? formatPercent(summary.swap.swapInRate) : undefined}
              sub={
                summary.swap?.swapInWinRate !== undefined
                  ? `${formatPercent(summary.swap.swapInWinRate)} win rate`
                  : undefined
              }
            />
            <Stat
              data-find={findKey.stat("swap_away_rate")}
              label="Swapped Away"
              value={summary.swap ? formatPercent(summary.swap.swapAwayRate) : undefined}
              sub={rankLabel(summary.swapAwayRank, summary.swapHeroCount)}
            />
            <Stat
              data-find={findKey.stat("matches")}
              label="Matches"
              value={summary.matches.toLocaleString("en-US")}
              sub="tracked"
            />
          </StatGroup>
        ) : (
          statsQuery.isError && (
            // Every section below reads these stats; without them the page would silently end after its header.
            <ErrorState
              variant="inline"
              title={`${heroName}'s stats did not load`}
              onRetry={() => void statsQuery.refetch()}
            />
          )
        )}
      </ProfileHeader>

      {summary && (
        <Section title={`${heroName} Builds`}>
          <div className="grid gap-4">
            {/* Side by side from a wide section, one height: the builds table stretches to the item list. */}
            <div className="@container">
              <div className="grid gap-4 @3xl:grid-cols-2">
                <HeroTopBuilds
                  heroName={heroName}
                  request={currentBuildParams(heroId, lists, preferences.dateFilter)}
                  rankRange={rankRange}
                />
                <HeroTopItems
                  heroId={heroId}
                  heroName={heroName}
                  heroMatches={summary.matches}
                  rankRange={rankRange}
                  request={currentItemStatsParams(lists, preferences.dateFilter)}
                />
              </div>
            </div>
            <HeroSkillOrder
              heroId={heroId}
              heroName={heroName}
              request={currentAbilityOrderParams(lists, summary.matches, preferences.dateFilter)}
              rankRange={rankRange}
            />
            <HeroImbueTargets
              heroId={heroId}
              heroName={heroName}
              heroMatches={summary.matches}
              rankRange={rankRange}
              request={currentItemStatsParams(lists, preferences.dateFilter)}
            />
          </div>
        </Section>
      )}

      {summary && (
        <Section title={`${heroName} Farm Pace`} data-find={findKey.stat("souls_by_time")}>
          <ChunkErrorBoundary>
            <Suspense fallback={<ChartLoading label={`${heroName} average souls by match time`} size="lg" />}>
              <HeroSoulsByTime
                heroId={heroId}
                heroName={heroName}
                request={currentStatsParams(lists, preferences.dateFilter)}
                rankRange={rankRange}
              />
            </Suspense>
          </ChunkErrorBoundary>
        </Section>
      )}

      {summary && (
        <Section title={`${heroName} Win Rate Trends`}>
          <div className="grid gap-4 lg:grid-cols-2">
            <ChunkErrorBoundary>
              <Suspense fallback={<ChartLoading label="win rate over time" size="lg" className="lg:col-span-2" />}>
                <HeroWinRateOverTime
                  className="lg:col-span-2"
                  heroId={heroId}
                  heroName={heroName}
                  request={currentStatsParams(lists, preferences.dateFilter)}
                  rankRange={rankRange}
                />
              </Suspense>
            </ChunkErrorBoundary>
            <ChunkErrorBoundary>
              <Suspense fallback={<ChartLoading label="win rate by rank" />}>
                <HeroWinRateByRank
                  heroId={heroId}
                  heroName={heroName}
                  request={byRankStatsParams(lists, preferences.dateFilter)}
                />
              </Suspense>
            </ChunkErrorBoundary>
            <ChunkErrorBoundary>
              <Suspense fallback={<ChartLoading label="win rate by match length" />}>
                <HeroWinRateByDuration
                  heroId={heroId}
                  heroName={heroName}
                  request={currentStatsParams(lists, preferences.dateFilter)}
                  rankRange={rankRange}
                />
              </Suspense>
            </ChunkErrorBoundary>
          </div>
        </Section>
      )}

      <Section title={`${heroName} Matchups & Synergies`} description={rankRange}>
        <HeroMatchupSummary heroName={heroName} matchups={matchups} onRetry={retryMatchups} />
        {/* One Show all for both sides, so the panels side by side keep one height. */}
        <div className="grid gap-4 lg:grid-cols-2">
          <Panel>
            <PanelHeader title={`${heroName} with Teammates`} />
            <HeroMatchupDetailsStatsTable
              stat={0}
              matchups={matchups}
              onRetry={retryMatchups}
              linkHeroes
              expanded={matchupsExpanded}
              onExpandedChange={setMatchupsExpanded}
            />
          </Panel>
          <Panel>
            <PanelHeader title={`${heroName} against Enemies`} />
            <HeroMatchupDetailsStatsTable
              stat={1}
              matchups={matchups}
              onRetry={retryMatchups}
              linkHeroes
              expanded={matchupsExpanded}
              onExpandedChange={setMatchupsExpanded}
            />
          </Panel>
        </div>
      </Section>

      <Section title={`More ${heroName} Stats`}>
        <nav aria-label={`More ${heroName} stats`} className="@container">
          <div className="grid gap-3 @xl:grid-cols-2 @4xl:grid-cols-3">
            <HeroLinkCard
              to="/analytics/heroes/matchup-details"
              search={{ hero_id: heroId }}
              icon={Swords}
              title="Counters"
              description={`Every hero ${heroName} beats or loses to, with the win rate swing.`}
            />
            <HeroLinkCard
              to="/analytics/heroes/combos"
              search={{ comb_include_heroes: heroId }}
              icon={UsersRound}
              title="Best Duos"
              description={`The teammates that win most often next to ${heroName}.`}
            />
            <HeroLinkCard
              to="/analytics/builds"
              search={{ hero: heroId }}
              icon={Hammer}
              title="Popular Builds"
              description={`The published ${heroName} builds players start with, and how each one wins.`}
            />
            <HeroLinkCard
              to="/analytics/items"
              search={{ hero: heroId }}
              icon={ShoppingBag}
              title="Item Builds"
              description={`Win rates, buy timings, and combos for every item on ${heroName}.`}
            />
            <HeroLinkCard
              to="/analytics/abilities"
              search={{ hero_id: heroId }}
              icon={ListOrdered}
              title="Ability Builds"
              description={`The most common ${heroName} skill orders and how often they win.`}
            />
            <HeroLinkCard
              to="/community/leaderboard"
              search={{ hero_id: heroId }}
              icon={Trophy}
              title="Top Players"
              description={`The highest ranked ${heroName} players in each region.`}
            />
            <HeroLinkCard
              to="/analytics/players"
              search={{ hero: heroId }}
              icon={Users}
              title="Player Scoreboard"
              description={`Who racks up the most kills, souls, and damage on ${heroName}.`}
            />
            <HeroLinkCard
              to="/community/heatmap"
              search={{ hero_id: heroId }}
              icon={Map}
              title="Kill Heatmap"
              description={`Where ${heroName} gets kills and dies across the map.`}
            />
            <HeroLinkCard
              to="/analytics/heroes/tier-list"
              search={{}}
              icon={Medal}
              title="Tier List"
              description={`Where ${heroName} ranks among every hero, from S to D tier.`}
            />
          </div>
        </nav>
      </Section>
    </PageShell>
  );
}
