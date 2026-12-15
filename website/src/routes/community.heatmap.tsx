import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { ClientOnly, createFileRoute } from "@tanstack/react-router";
import type { AnalyticsApiKillDeathStatsRequest } from "deadlock_api_client";
import { MapIcon } from "lucide-react";
import { parseAsBoolean, parseAsInteger, parseAsStringLiteral, useQueryState } from "nuqs";
import { lazy, Suspense, useMemo } from "react";

import { Filter } from "~/components/domain/filters";
import type { ModeWithRank } from "~/components/domain/filters/ModeWithRankFilter";
import HeatmapCanvas from "~/components/features/heatmap/HeatmapCanvas";
import { HeatmapViewToggle } from "~/components/features/heatmap/HeatmapViewToggle";
import {
  MAP_ART,
  MAP_CLIENT_VERSION,
  MAP_REWORK_START,
  MAP_REWORK_UNIX,
  mapEraOf,
  trimToCurrentLayout,
} from "~/components/features/heatmap/map-era";
import { FilterToggleCell } from "~/components/patterns/filter-bar/FilterCell";
import { StringOption, StringSelector } from "~/components/patterns/filter-bar/StringSelector";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { ChunkErrorBoundary } from "~/components/patterns/states/ChunkErrorBoundary";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { combineQueryStates } from "~/components/patterns/states/QueryRenderer";
import { StaleOverlay } from "~/components/patterns/states/StaleOverlay";
import { Alert, AlertDescription, AlertTitle } from "~/components/ui/alert";
import { Button } from "~/components/ui/button";
import { SegmentedItem } from "~/components/ui/segmented";
import { useAccountFilter } from "~/hooks/useAccountFilter";
import { useHeroById } from "~/hooks/useAssetById";
import { useDateFilterPreference } from "~/hooks/useDateFilterPreference";
import { useDateRangeState } from "~/hooks/useDateRangeState";
import { useModeState } from "~/hooks/useModeState";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { usePeriodLists } from "~/hooks/usePeriodLists";
import { getEffectiveRankRange } from "~/lib/game-mode";
import { customPeriod, defaultPeriod as defaultPeriodOf, periodRange } from "~/lib/period";
import { prefetchCached } from "~/lib/prefetch-safe";
import { MAX_BADGE } from "~/lib/rank-utils";
import { pageTitle, seo } from "~/lib/seo";
import { loadPeriodLists } from "~/queries/asset-queries";
import { killDeathStatsQueryOptions, mapQueryOptions } from "~/queries/heatmap-queries";

const Heatmap3D = lazy(() => import("~/components/features/heatmap/Heatmap3D"));

const VIEW_MODES = ["kills", "deaths", "kd", "share"] as const;
const TEAM_NAMES = ["The Hidden King", "The Archmother"] as const;
/** The match time filter's upper end; at it, the filter is off. */
const MAX_GAME_TIME_S = 3600;

const VIEW_MODE_LABELS: Record<(typeof VIEW_MODES)[number], string> = {
  kills: "Kills",
  deaths: "Deaths",
  kd: "K/D",
  share: "Kill Share",
};

export const Route = createFileRoute("/community/heatmap")({
  component: HeatmapPage,
  // Kill/death stats are ~2 MB and only feed a client-side canvas, so they are
  // fetched after hydration instead of being dehydrated into the HTML.
  loader: async ({ context: { queryClient } }) => {
    await Promise.all([
      // The default range is on the current layout, whose map is the latest build's.
      prefetchCached(queryClient, mapQueryOptions()),
      loadPeriodLists(queryClient),
    ]);
  },
  head: () =>
    seo({
      title: pageTitle("Deadlock Interactive Map: Kill & Death Heatmap"),
      description:
        "Interactive Deadlock map of where kills and deaths happen: heatmaps by hero, rank and match time, K/D and kill share, in 2D or 3D.",
      path: "/community/heatmap",
    }),
});

function HeatmapPage() {
  const [viewMode, setViewMode] = useQueryState("view", parseAsStringLiteral(VIEW_MODES).withDefault("kills"));
  const [team, setTeam] = useQueryState("team", parseAsInteger.withDefault(0));
  const [is3D, setIs3D] = useQueryState("3d", parseAsBoolean.withDefault(false));
  const [heroId, setHeroId] = useQueryState("hero_id", parseAsInteger);
  const { mode, setMode, gameMode, matchMode } = useModeState();
  const { accountId, accountIds, setAccountId } = useAccountFilter();
  const [minRankId, setMinRankId] = useQueryState("min_rank", parseAsInteger.withDefault(0));
  const [maxRankId, setMaxRankId] = useQueryState("max_rank", parseAsInteger.withDefault(MAX_BADGE));
  const [minGameTime, setMinGameTime] = useQueryState("min_game_time", parseAsInteger.withDefault(0));
  const [maxGameTime, setMaxGameTime] = useQueryState("max_game_time", parseAsInteger.withDefault(MAX_GAME_TIME_S));
  const [minEvents, setMinEvents] = useQueryState("min_events", parseAsInteger.withDefault(0));
  const [outlier, setOutlierSensitivity] = useQueryState(
    "outlier",
    parseAsInteger.withDefault(9900).withOptions({ history: "replace" }),
  );
  // The slider's range (80-100%): an edited `?outlier=5000` saturated half the map with the thumb stuck at its minimum.
  const sensitivity = Math.min(10000, Math.max(8000, outlier));
  // Positions from two map layouts do not add up, so the default season or patch starts no earlier than the current one.
  const lists = usePeriodLists();
  const { preference } = useDateFilterPreference();
  const layoutDefaultPeriod = useMemo(() => {
    const period = defaultPeriodOf(lists, preference);
    const range = periodRange(period, lists) ?? [undefined, undefined];
    const trimmed = trimToCurrentLayout(range);
    return trimmed === range ? period : customPeriod(trimmed[0], trimmed[1]);
  }, [lists, preference]);
  const { period, range, startDate, endDate, handlePeriodChange, defaultPeriod } =
    useDateRangeState(layoutDefaultPeriod);

  const { effectiveMinRankId, effectiveMaxRankId } = getEffectiveRankRange(mode, minRankId, maxRankId);
  const bounds = useNormalizedTimeRange(startDate, endDate);
  // A range starting at the map rework keeps its exact second, instead of midnight with the day's old-layout matches.
  const minUnixTimestamp = range[0]?.unix() === MAP_REWORK_UNIX ? MAP_REWORK_UNIX : bounds.minUnixTimestamp;
  const { maxUnixTimestamp } = bounds;
  // The map images have to be the layout the positions were recorded on.
  const { era, spansRework } = mapEraOf(minUnixTimestamp, maxUnixTimestamp);

  const requestParams: AnalyticsApiKillDeathStatsRequest = {
    team,
    heroIds: heroId ? String(heroId) : undefined,
    gameMode,
    matchMode,
    minAverageBadge: effectiveMinRankId || undefined,
    maxAverageBadge: effectiveMaxRankId != null && effectiveMaxRankId < MAX_BADGE ? effectiveMaxRankId : undefined,
    minUnixTimestamp: minUnixTimestamp ?? 0,
    maxUnixTimestamp,
    minGameTimeS: minGameTime || undefined,
    maxGameTimeS: maxGameTime < MAX_GAME_TIME_S ? maxGameTime : undefined,
    accountIds,
  };

  const { hero } = useHeroById(heroId ?? -1);
  // The map's accessible name says whose events it draws.
  const scope = [TEAM_NAMES[team] ?? `Team ${team}`, heroId ? (hero?.name ?? `hero ${heroId}`) : "all heroes"].join(
    ", ",
  );

  const mapQuery = useQuery(mapQueryOptions(MAP_CLIENT_VERSION[era]));
  // A filter change keeps the old map, dimmed, until the new positions arrive, instead of blanking the page.
  // `useQuery`, not `useQueries`: the latter starts a new observer for the new key, which has no previous data.
  const killDeathQuery = useQuery({ ...killDeathStatsQueryOptions(requestParams), placeholderData: keepPreviousData });

  // The share view divides the hero's kills by everyone's under the same filters.
  const comparesShare = viewMode === "share" && heroId != null;
  const baselineQuery = useQuery({
    ...killDeathStatsQueryOptions({ ...requestParams, heroIds: undefined }),
    enabled: comparesShare,
    placeholderData: keepPreviousData,
  });

  const { isPending, isError, error } = combineQueryStates(
    mapQuery,
    killDeathQuery,
    ...(comparesShare ? [baselineQuery] : []),
  );

  // The 2D canvas and the 3D view draw the same data with the same controls.
  const heatmapProps =
    mapQuery.data && killDeathQuery.data
      ? {
          data: killDeathQuery.data,
          mapData: mapQuery.data,
          art: MAP_ART[era],
          viewMode,
          sensitivity: sensitivity / 10000,
          minEvents,
          baseline: baselineQuery.data,
          onSensitivityChange: (v: number) => setOutlierSensitivity(Math.round(v * 10000)),
          scope,
          prompt: viewMode === "share" && heroId == null ? "Pick a hero to see their share of the kills" : undefined,
          viewToggle: <HeatmapViewToggle is3D={is3D} onChange={(next) => void setIs3D(next || null)} />,
        }
      : null;

  const handleModeWithRankChange = ({ mode: nextMode, rank: [min, max] }: ModeWithRank) => {
    setMode(nextMode);
    void setMinRankId(min);
    void setMaxRankId(max);
  };

  return (
    <PageShell height="viewport">
      <PageHeader
        title="Deadlock Map: Kill & Death Heatmap"
        description="Visualize kill and death hotspots across the map"
      />

      <Filter.Root>
        <Filter.Account value={accountId} onValueChange={setAccountId} />
        <StringSelector
          label="Team"
          value={String(team)}
          defaultValue="0"
          onValueChange={(next) => setTeam(Number(next))}
        >
          {TEAM_NAMES.map((name, index) => (
            <StringOption key={name} value={String(index)}>
              {name}
            </StringOption>
          ))}
        </StringSelector>
        <FilterToggleCell label="Show" value={viewMode} defaultValue="kills" onValueChange={setViewMode}>
          {VIEW_MODES.map((viewModeOption) => (
            <SegmentedItem key={viewModeOption} value={viewModeOption}>
              {VIEW_MODE_LABELS[viewModeOption]}
            </SegmentedItem>
          ))}
        </FilterToggleCell>
        <Filter.Hero value={heroId} onValueChange={setHeroId} allowNull />
        <Filter.ModeWithRank value={{ mode, rank: [minRankId, maxRankId] }} onValueChange={handleModeWithRankChange} />
        <Filter.TimeRange
          value={[minGameTime || undefined, maxGameTime < MAX_GAME_TIME_S ? maxGameTime : undefined]}
          onValueChange={([min, max]) => {
            void setMinGameTime(min ?? 0);
            void setMaxGameTime(max ?? MAX_GAME_TIME_S);
          }}
          label="Match Time"
          title="Kill/Death Time Window"
        />
        <Filter.MinMatches
          label="Min Events"
          value={minEvents}
          onValueChange={setMinEvents}
          min={0}
          step={5}
          defaultValue={0}
        />
        <Filter.SeasonPatchDate value={period} onValueChange={handlePeriodChange} defaultValue={defaultPeriod} />
      </Filter.Root>

      {spansRework && (
        // oxlint-disable-next-line jsx-a11y/prefer-tag-over-role -- Alert contains block content; a filter hint is announced politely, not as an alert.
        <Alert variant="info" live="polite">
          <MapIcon aria-hidden="true" />
          <AlertTitle>This range covers two map layouts</AlertTitle>
          <AlertDescription>
            <p>
              The City Never Sleeps update rebuilt the map on September 29, 2026. Kills and deaths from before it were
              on the old streets, so they land in the wrong places on the new map drawn here.
            </p>
            <Button
              size="sm"
              variant="outline"
              onClick={() => handlePeriodChange(customPeriod(MAP_REWORK_START, range[1]), "custom")}
            >
              Only show matches since the update
            </Button>
          </AlertDescription>
        </Alert>
      )}

      <div className="flex min-h-72 flex-1 items-center justify-center">
        {isPending ? (
          <LoadingState label="heatmap" />
        ) : isError ? (
          <ErrorState
            title="Failed to load heatmap data"
            description={error?.message}
            retrying={mapQuery.isFetching || killDeathQuery.isFetching || baselineQuery.isFetching}
            onRetry={() => {
              if (mapQuery.isError) void mapQuery.refetch();
              if (killDeathQuery.isError) void killDeathQuery.refetch();
              if (baselineQuery.isError) void baselineQuery.refetch();
            }}
          />
        ) : killDeathQuery.data?.length === 0 ? (
          <EmptyState
            title="No kills or deaths for these filters"
            description="Kill positions cover matches from the last two months only. Try a more recent date range or wider filters."
          />
        ) : heatmapProps ? (
          <StaleOverlay
            active={killDeathQuery.isPlaceholderData || (comparesShare && baselineQuery.isPlaceholderData)}
            label="heatmap"
            className="size-full"
          >
            {is3D ? (
              <ChunkErrorBoundary>
                {/* Browser only: the server build stubs it (plugins/client-only-modules.mjs). */}
                <ClientOnly fallback={<LoadingState label="3D heatmap" />}>
                  <Suspense fallback={<LoadingState label="3D heatmap" />}>
                    <Heatmap3D {...heatmapProps} />
                  </Suspense>
                </ClientOnly>
              </ChunkErrorBoundary>
            ) : (
              <HeatmapCanvas {...heatmapProps} />
            )}
          </StaleOverlay>
        ) : null}
      </div>
    </PageShell>
  );
}
