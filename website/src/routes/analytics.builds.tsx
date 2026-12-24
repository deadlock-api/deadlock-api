import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { parseAsArrayOf, parseAsInteger, parseAsStringLiteral, throttle, useQueryState, useQueryStates } from "nuqs";
import { startTransition, Suspense } from "react";

import { Filter } from "~/components/domain/filters";
import { BuildsExplorer, heroBuildStatsRequest, useBuildFacets } from "~/components/features/builds/BuildsExplorer";
import { BuildColumnsFilter } from "~/components/features/builds/BuildTable";
import type { TriState } from "~/components/patterns/filter-bar/TriStateSelector";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { day } from "~/dayjs";
import { useAccountFilter } from "~/hooks/useAccountFilter";
import { useKnownHeroId } from "~/hooks/useAssetById";
import { useDateRangeState } from "~/hooks/useDateRangeState";
import { useMinMatchesState } from "~/hooks/useMinMatchesState";
import { useModeState } from "~/hooks/useModeState";
import { designerBuildFromGame, designerHref, stageNames } from "~/lib/build-designer-code";
import { GENERATED_BUILDS_FILTERS } from "~/lib/build-stats";
import {
  DEFAULT_MATCH_MODE,
  DEFAULT_MODE,
  getEffectiveRankRange,
  MATCH_MODES,
  MODE_CONFIG,
  modeFromParams,
} from "~/lib/game-mode";
import { isPlayableHero } from "~/lib/hero-roster";
import { defaultTemporalCoverage, defaultUnixRange } from "~/lib/period";
import { catchPrefetch, ensureCached, prefetchCached } from "~/lib/prefetch-safe";
import { DEFAULT_RANK_RANGE } from "~/lib/rank-utils";
import { datasetJsonLd, pageTitle, seo, SITE_URL } from "~/lib/seo";
import { heroesQueryOptions, itemUpgradesQueryOptions, loadPeriodLists } from "~/queries/asset-queries";
import {
  buildMetaBatches,
  heroBuildMetaQueryOptions,
  heroBuildStatsQueryOptions,
} from "~/queries/hero-build-stats-query";
import { heroStatsQueryOptions } from "~/queries/hero-stats-query";

const DEFAULT_HERO_ID = 2;
const DEFAULT_MIN_MATCHES = 20;
const DEFAULT_MIN_PLAYERS = 1;
const TITLE = "Deadlock Build Stats: Best Hero Builds by Win Rate";
const DESCRIPTION =
  "Win rates of the published Deadlock hero builds players start their matches with: how popular each is, its items and skill order, by rank and patch.";

/** The hero builds analytics endpoint counts normal matches only; Street Brawl has no build to choose. */
const MODES = ["normal_all", "normal_ranked", "normal_unranked"] as const;

/** A choice re-renders the page in a transition, so the tap paints first; one choice is one history entry. */
const together = { limitUrlUpdates: throttle(50) };

export const Route = createFileRoute("/analytics/builds")({
  component: BuildsPage,
  // The filters live in the URL under nuqs; read them here so the loader warms the request the page will make, and a
  // shared link with a rank or mode renders its builds on the server too. A custom date range is left to the browser.
  loaderDeps: ({ search }) => {
    const { hero, min_rank, max_rank, min_matches, min_duration_s, max_duration_s, game_mode, match_mode, date_range } =
      search as Record<string, unknown>;
    const integer = <T,>(value: unknown, fallback: T) =>
      typeof value === "number" && Number.isInteger(value) ? value : fallback;
    const urlMode = modeFromParams(
      game_mode === "street_brawl" ? "street_brawl" : "normal",
      MATCH_MODES.find((mode) => mode === match_mode) ?? DEFAULT_MATCH_MODE,
    );
    const mode = urlMode === "street_brawl" ? DEFAULT_MODE : urlMode;
    const { effectiveMinRankId, effectiveMaxRankId } = getEffectiveRankRange(
      mode,
      integer(min_rank, DEFAULT_RANK_RANGE.min),
      integer(max_rank, DEFAULT_RANK_RANGE.max),
    );
    return {
      heroId: integer(hero, DEFAULT_HERO_ID),
      heroInUrl: hero !== undefined,
      minRankId: effectiveMinRankId,
      maxRankId: effectiveMaxRankId,
      minMatches: integer(min_matches, DEFAULT_MIN_MATCHES),
      minDurationS: integer(min_duration_s, undefined),
      maxDurationS: integer(max_duration_s, undefined),
      matchMode: MODE_CONFIG[mode].matchMode,
      customDates: date_range !== undefined,
    };
  },
  loader: async ({ context: { queryClient, preferences }, deps }) => {
    const [lists, heroes] = await Promise.all([
      loadPeriodLists(queryClient),
      catchPrefetch(ensureCached(queryClient, heroesQueryOptions)),
    ]);
    const range = defaultUnixRange(lists, preferences.dateFilter);
    // Only a hero the URL names goes in the title: the bare page is the one search engines index, for every hero.
    const hero = deps.heroInUrl ? heroes?.find(({ id }) => id === deps.heroId) : undefined;
    const pageData = {
      coverage: defaultTemporalCoverage(lists, preferences.dateFilter),
      hero: hero && isPlayableHero(hero) ? { id: hero.id, name: hero.name } : undefined,
    };
    if (deps.customDates) return pageData;
    // The item names of the build tiles and the hero's own win rate the builds are read against, so the server HTML
    // has them instead of "Item" and a placeholder. The heroes pages warm both, so they are usually cached.
    const context = Promise.all([
      prefetchCached(queryClient, itemUpgradesQueryOptions),
      prefetchCached(
        queryClient,
        heroStatsQueryOptions({
          gameMode: "normal",
          matchMode: deps.matchMode,
          minAverageBadge: deps.minRankId,
          maxAverageBadge: deps.maxRankId,
          ...range,
          minDurationS: deps.minDurationS,
          maxDurationS: deps.maxDurationS,
        }),
      ),
    ]);
    const stats = await prefetchCached(
      queryClient,
      heroBuildStatsQueryOptions(
        heroBuildStatsRequest({
          heroId: deps.heroId,
          minRankId: deps.minRankId,
          maxRankId: deps.maxRankId,
          ...range,
          minDurationS: deps.minDurationS,
          maxDurationS: deps.maxDurationS,
          minMatches: deps.minMatches,
          matchMode: deps.matchMode,
        }),
      ),
    );
    // The build names are the page's content: the server waits for them so its HTML carries them, and a navigation
    // in the browser too, so the build panel shows whole instead of growing its row under a skeleton.
    if (stats) {
      await Promise.all(
        buildMetaBatches(stats.map((row) => row.hero_build_id)).map((batch) =>
          prefetchCached(queryClient, heroBuildMetaQueryOptions(deps.heroId, batch)),
        ),
      );
    }
    await context;
    return pageData;
  },
  head: ({ loaderData }) =>
    seo({
      // The hero first: a narrow browser tab cuts the end off.
      title: pageTitle(loaderData?.hero ? `${loaderData.hero.name} Build Stats` : TITLE),
      description: DESCRIPTION,
      path: "/analytics/builds",
      shareUrl: loaderData?.hero ? `${SITE_URL}/analytics/builds?hero=${loaderData.hero.id}` : undefined,
      jsonLd: datasetJsonLd({
        name: TITLE,
        description: DESCRIPTION,
        path: "/analytics/builds",
        keywords: ["Deadlock", "hero builds", "build win rates", "best builds"],
        variableMeasured: ["win rate", "matches played", "players"],
        apiPath: "/v1/analytics/hero-build-stats/{hero_id}",
        temporalCoverage: loaderData?.coverage,
      }),
    }),
});

function BuildsPage() {
  const navigate = useNavigate();
  const [heroParam, setHero] = useQueryState(
    "hero",
    // Picking the default hero keeps it in the URL, which the page title reads it from.
    parseAsInteger.withDefault(DEFAULT_HERO_ID).withOptions({ clearOnDefault: false }),
  );
  const heroId = useKnownHeroId(heroParam) ?? DEFAULT_HERO_ID;
  const [buildId, setBuildId] = useQueryState("build", parseAsInteger);
  const [minRankId, setMinRankId] = useQueryState("min_rank", parseAsInteger.withDefault(DEFAULT_RANK_RANGE.min));
  const [maxRankId, setMaxRankId] = useQueryState("max_rank", parseAsInteger.withDefault(DEFAULT_RANK_RANGE.max));
  const [duration, setDuration] = useQueryStates({ min_duration_s: parseAsInteger, max_duration_s: parseAsInteger });
  const minDurationS = duration.min_duration_s ?? undefined;
  const maxDurationS = duration.max_duration_s ?? undefined;
  const [minPlayers, setMinPlayers] = useQueryState("min_players", parseAsInteger.withDefault(DEFAULT_MIN_PLAYERS));
  const { mode: urlMode, setMode } = useModeState();
  // A Street Brawl link from another page reads as the default mode here.
  const mode = urlMode === "street_brawl" ? DEFAULT_MODE : urlMode;
  const { period, startDate, endDate, handlePeriodChange, defaultPeriod } = useDateRangeState();
  const { effectiveMinRankId, effectiveMaxRankId } = getEffectiveRankRange(mode, minRankId, maxRankId);
  const { accountId, accountIds, setAccountId } = useAccountFilter();
  // Builds with fewer matches are left out: their win rates are noise. A patron's own builds show from one match.
  const { minMatches, setMinMatches, defaultMinMatches } = useMinMatchesState(
    "min_matches",
    DEFAULT_MIN_MATCHES,
    accountIds,
  );
  // What a build is rather than how its matches went: one update sets both tag lists.
  const [tagParams, setTagParams] = useQueryStates({
    with_tags: parseAsArrayOf(parseAsInteger).withDefault([]),
    without_tags: parseAsArrayOf(parseAsInteger).withDefault([]),
  });
  const [language, setLanguage] = useQueryState("lang", parseAsInteger);
  const [updatedDays, setUpdatedDays] = useQueryState("updated", parseAsInteger);
  const [minNotesPercent, setMinNotesPercent] = useQueryState("min_notes", parseAsInteger);
  const [generated, setGenerated] = useQueryState("ai", parseAsStringLiteral(GENERATED_BUILDS_FILTERS));
  const tagStates = new Map<number, TriState>([
    ...tagParams.with_tags.map((id): [number, TriState] => [id, "included"]),
    ...tagParams.without_tags.map((id): [number, TriState] => [id, "excluded"]),
  ]);
  const metaFilters = {
    withTags: tagParams.with_tags,
    withoutTags: tagParams.without_tags,
    language,
    // From the start of the day (UTC), so the server and the browser draw the same list.
    updatedSince: updatedDays === null ? null : day.utc().startOf("day").subtract(updatedDays, "day").unix(),
    minNotesPercent,
    generated,
  };
  const facets = useBuildFacets({
    heroId,
    minRankId: effectiveMinRankId,
    maxRankId: effectiveMaxRankId,
    minDate: startDate,
    maxDate: endDate,
    minDurationS,
    maxDurationS,
    minMatches,
    minPlayers,
    matchMode: MODE_CONFIG[mode].matchMode,
    accountIds,
  });

  return (
    <PageShell>
      <PageHeader title="Build Stats" description="How the published hero builds win when players start with them.">
        <p>
          Every Deadlock match records the hero build each player had selected when it started. This page counts those
          matches for every published build of a hero: how often it was played, by how many players, and how it won
          against the hero&apos;s other builds. For each build it shows what its players really buy and when, how
          closely they keep to its skill order, which enemy heroes it beats, and how they play against all of the
          hero&apos;s builds. Only matches with a processed replay record the build. A difference takes a color only
          where it stands out of the noise of its sample, and the gap between two win rates is in percentage points
          (pp).
        </p>
      </PageHeader>

      <Filter.Root>
        <Filter.Account value={accountId} onValueChange={(next) => startTransition(() => setAccountId(next))} />
        <Filter.Hero
          value={heroId}
          defaultValue={DEFAULT_HERO_ID}
          onValueChange={(id) => {
            if (id == null) return;
            startTransition(() => {
              void setHero(id, together);
              void setBuildId(null, together);
            });
          }}
        />
        <Filter.ModeWithRank
          value={{ mode, rank: [minRankId, maxRankId] }}
          defaultValue={{ mode: DEFAULT_MODE, rank: [DEFAULT_RANK_RANGE.min, DEFAULT_RANK_RANGE.max] }}
          modes={MODES}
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
        {/* What the build is: when it was updated, then the two short cells, which share a phone's row. */}
        <Filter.BuildUpdated
          value={updatedDays}
          onValueChange={(next) => startTransition(() => void setUpdatedDays(next, together))}
        />
        <Filter.BuildTags
          tagIds={facets.tagIds}
          value={tagStates}
          onValueChange={(next) => {
            const ids = (state: TriState) => {
              const matching = [...next].filter(([, s]) => s === state).map(([id]) => id);
              return matching.length > 0 ? matching : null;
            };
            startTransition(
              () => void setTagParams({ with_tags: ids("included"), without_tags: ids("excluded") }, together),
            );
          }}
        />
        <Filter.BuildLanguage
          languages={facets.languages}
          value={language}
          onValueChange={(next) => startTransition(() => void setLanguage(next, together))}
        />
        <Filter.BuildNotes
          value={minNotesPercent}
          onValueChange={(next) => startTransition(() => void setMinNotesPercent(next, together))}
        />
        <Filter.BuildGenerated
          value={generated}
          onValueChange={(next) => startTransition(() => void setGenerated(next, together))}
        />
        <Filter.MinMatches
          label="Players"
          step={5}
          min={DEFAULT_MIN_PLAYERS}
          value={minPlayers}
          onValueChange={(next) => startTransition(() => void setMinPlayers(next, together))}
          defaultValue={DEFAULT_MIN_PLAYERS}
        />
        <Filter.SeasonPatchDate value={period} onValueChange={handlePeriodChange} defaultValue={defaultPeriod} />
        <>
          <Filter.MinMatches
            value={minMatches}
            onValueChange={(next) => startTransition(() => void setMinMatches(next, together))}
            defaultValue={defaultMinMatches}
          />
          <Filter.MatchDuration
            value={[minDurationS, maxDurationS]}
            onValueChange={([min, max]) =>
              startTransition(
                () => void setDuration({ min_duration_s: min ?? null, max_duration_s: max ?? null }, together),
              )
            }
          />
        </>
        <BuildColumnsFilter />
      </Filter.Root>

      <ChunkErrorBoundary>
        <Suspense fallback={<LoadingState />}>
          <BuildsExplorer
            heroId={heroId}
            minRankId={effectiveMinRankId}
            maxRankId={effectiveMaxRankId}
            minDate={startDate}
            maxDate={endDate}
            minDurationS={minDurationS}
            maxDurationS={maxDurationS}
            minMatches={minMatches}
            minPlayers={minPlayers}
            metaFilters={metaFilters}
            matchMode={MODE_CONFIG[mode].matchMode}
            accountIds={accountIds}
            buildId={buildId}
            onBuildIdChange={(id) => void setBuildId(id)}
            onMinMatchesChange={(next) => startTransition(() => void setMinMatches(next, together))}
            // The search takes a build ID or a game code: a build of another hero switches the hero.
            onBuildFound={(choice) =>
              startTransition(() => {
                void setHero(choice.heroId, together);
                void setBuildId(choice.buildId, together);
              })
            }
            // A player's own build, not published: it has no stats here, but opens in the Build Designer.
            onUnpublishedBuild={(build) =>
              void navigate({ href: designerHref(designerBuildFromGame(build, stageNames(false))) })
            }
          />
        </Suspense>
      </ChunkErrorBoundary>
    </PageShell>
  );
}
