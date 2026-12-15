import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import type { AnalyticsApiHeroCountersStatsRequest } from "deadlock_api_client";
import { DicesIcon, SearchIcon, UsersRoundIcon } from "lucide-react";
import { type Options, parseAsBoolean, parseAsInteger, useQueryState } from "nuqs";
import { useCallback, useEffect, useMemo, useState } from "react";

import { Filter } from "~/components/domain/filters";
import { formatDateRange } from "~/components/domain/filters/utils";
import { CounterMatrix } from "~/components/features/team-builder/CounterMatrix";
import { DetailDialog } from "~/components/features/team-builder/DetailDialog";
import { DraftBoard } from "~/components/features/team-builder/DraftBoard";
import { HeroPicker, type PickerTarget } from "~/components/features/team-builder/HeroPicker";
import { LaneCards } from "~/components/features/team-builder/LaneCards";
import { MatchImportControl } from "~/components/features/team-builder/MatchImportControl";
import { NextPickPanel } from "~/components/features/team-builder/NextPickPanel";
import { PairDetailBody } from "~/components/features/team-builder/PairDetailDialog";
import { PairsPanel } from "~/components/features/team-builder/PairsPanel";
import { PageHeader } from "~/components/patterns/page/PageHeader";
import { PageShell } from "~/components/patterns/page/PageShell";
import { Panel } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { combineQueryStates } from "~/components/patterns/states/QueryRenderer";
import { Button } from "~/components/ui/button";
import { useAccountFilter } from "~/hooks/useAccountFilter";
import { useDateRangeState } from "~/hooks/useDateRangeState";
import { useDraft, DRAFT_URL_UPDATES } from "~/hooks/useDraft";
import { useModeState } from "~/hooks/useModeState";
import { useNormalizedTimeRange } from "~/hooks/useNormalizedTimeRange";
import { type Mode, MODE_CONFIG, modeIncluding } from "~/lib/game-mode";
import { MAX_BADGE } from "~/lib/rank-utils";
import { pageTitle, seo } from "~/lib/seo";
import {
  analyzeDraft,
  filled,
  type PairRow,
  rankSwaps,
  recommendPicks,
  type Side,
  SoulCurves,
  StatsIndex,
  type Swap,
  suggestLaneAssignment,
} from "~/lib/team-builder/analysis";
import { lanesOf, TEAM_SIZE } from "~/lib/team-builder/lanes";
import { nextEmptySlot } from "~/lib/team-builder/next-slot";
import type { RawMatchMetadata } from "~/lib/tracker/match-metadata";
import { playableHeroesQueryOptions } from "~/queries/asset-queries";
import { heroStatsQueryOptions } from "~/queries/hero-stats-query";
import { laneMatchupStatsQueryOptions } from "~/queries/lane-matchup-query";
import { laneSoulCurveQueryOptions } from "~/queries/lane-soul-curve-query";
import {
  type ImportedMatch,
  matchMetadataQueryOptions,
  parseImportedMatch,
  recentMatchesQueryOptions,
} from "~/queries/match-import-query";
import { draftCounterStatsQueryOptions, draftSynergyStatsQueryOptions } from "~/queries/team-builder-queries";

const DEFAULT_MIN_RANK = 0;
const DEFAULT_MAX_RANK = MAX_BADGE;

export const Route = createFileRoute("/analytics/team-builder")({
  component: TeamBuilderPage,
  head: () =>
    seo({
      title: pageTitle("Deadlock Team Builder: Team Comp & Draft Tool"),
      description:
        "Build a Deadlock team comp and analyze the draft: predicted win rate for a 6v6 with lanes or a 4v4 Street Brawl, from lane matchups, synergy and counters.",
      path: "/analytics/team-builder",
    }),
});

function TeamBuilderPage() {
  const queryClient = useQueryClient();
  const [importedMatchId, setImportedMatchId] = useQueryState(
    "match",
    parseAsInteger.withOptions({ limitUrlUpdates: DRAFT_URL_UPDATES }),
  );
  const [sidesSwapped, setSidesSwapped] = useQueryState(
    "swap",
    parseAsBoolean.withDefault(false).withOptions({ limitUrlUpdates: DRAFT_URL_UPDATES }),
  );
  // Editing any slot means the board no longer mirrors the imported match, so the reference is dropped
  // rather than left pointing at a draft it does not describe. `loadMatch` re-sets it afterwards.
  const forgetImport = useCallback(() => {
    void setImportedMatchId(null);
    void setSidesSwapped(null);
  }, [setImportedMatchId, setSidesSwapped]);
  const { mode, setMode, gameMode, matchMode } = useModeState();
  const controls = useDraft(gameMode, forgetImport);
  const { draft, setSlot, setSide, clearAll, nextOpenSlot } = controls;
  const hasLanes = lanesOf(gameMode).length > 0;

  // A 6v6 draft says nothing about a 4v4 and the other way round, so crossing between the two game
  // modes starts the board over. Ranked and unranked share a board.
  const changeMode = (next: Mode) => {
    if (MODE_CONFIG[next].gameMode !== gameMode) {
      forgetImport();
      clearAll();
    }
    setMode(next);
  };
  const [minRankId, setMinRankId] = useQueryState("min_rank", parseAsInteger.withDefault(DEFAULT_MIN_RANK));
  const [maxRankId, setMaxRankId] = useQueryState("max_rank", parseAsInteger.withDefault(DEFAULT_MAX_RANK));
  const { period, range, startDate, endDate, handlePeriodChange, defaultPeriod } = useDateRangeState();
  const { minUnixTimestamp, maxUnixTimestamp } = useNormalizedTimeRange(startDate, endDate);
  const { accountId, accountIds, setAccountId } = useAccountFilter();

  const [pickerTarget, setPickerTarget] = useState<PickerTarget | null>(null);
  const [pairDetail, setPairDetail] = useState<PairRow | null>(null);
  const [importError, setImportError] = useState<string | null>(null);
  const [importing, setImporting] = useState(false);

  const supportsRank = MODE_CONFIG[mode].supportsRank;
  const sharedFilters = {
    gameMode,
    matchMode,
    minUnixTimestamp: minUnixTimestamp ?? 0,
    maxUnixTimestamp,
    minAverageBadge: !supportsRank || minRankId === 0 ? undefined : minRankId,
    maxAverageBadge: !supportsRank || maxRankId >= DEFAULT_MAX_RANK ? undefined : maxRankId,
    accountIds,
  };

  // Synergy and counters are read lane-agnostically; the lane endpoint is what supplies the
  // laning-phase term, so the three model inputs stay independent of one another.
  const matrixParams = { ...sharedFilters, sameLaneFilter: false, minMatches: 1 };
  const laneCounterParams: AnalyticsApiHeroCountersStatsRequest = { ...matrixParams, sameLaneFilter: true };

  const [heroesQuery, heroStatsQuery, synergyQuery, counterQuery, laneCounterQuery] = useQueries({
    queries: [
      playableHeroesQueryOptions,
      heroStatsQueryOptions(sharedFilters),
      draftSynergyStatsQueryOptions(matrixParams),
      draftCounterStatsQueryOptions(matrixParams),
      draftCounterStatsQueryOptions(laneCounterParams),
    ],
  });

  const importQuery = useQuery(matchMetadataQueryOptions(importedMatchId));
  const allyTeam = sidesSwapped ? 1 : 0;
  const imported = useMemo(
    () => (importQuery.data ? parseImportedMatch(importQuery.data, allyTeam) : null),
    [importQuery.data, allyTeam],
  );

  const allyHeroes = filled(draft.ally);
  const enemyHeroes = filled(draft.enemy);
  // The endpoint filters by set membership, so sorting keeps a pure lane reshuffle on the same
  // cache entry instead of refetching identical rows under a new key.
  const laneParams = {
    ...sharedFilters,
    heroIds: [...allyHeroes].sort((a, b) => a - b),
    enemyHeroIds: [...enemyHeroes].sort((a, b) => a - b),
    minMatches: 1,
  };
  // Both lane endpoints are meaningless without lanes, so Street Brawl never asks for them.
  const laneMatchupOptions = laneMatchupStatsQueryOptions(laneParams);
  const laneQuery = useQuery({ ...laneMatchupOptions, enabled: hasLanes && laneMatchupOptions.enabled });
  const soulCurveOptions = laneSoulCurveQueryOptions(laneParams);
  const soulCurveQuery = useQuery({ ...soulCurveOptions, enabled: hasLanes && soulCurveOptions.enabled });

  const index = useMemo(
    () =>
      new StatsIndex(
        gameMode,
        heroStatsQuery.data,
        synergyQuery.data,
        counterQuery.data,
        laneCounterQuery.data,
        laneQuery.data,
      ),
    [gameMode, heroStatsQuery.data, synergyQuery.data, counterQuery.data, laneCounterQuery.data, laneQuery.data],
  );
  const soulCurves = useMemo(() => new SoulCurves(soulCurveQuery.data), [soulCurveQuery.data]);

  const playableHeroes = useMemo(() => heroesQuery.data ?? [], [heroesQuery.data]);
  const candidates = useMemo(() => playableHeroes.map((hero) => hero.id), [playableHeroes]);

  const analysis = useMemo(() => analyzeDraft(draft, index), [draft, index]);
  const recommendations = useMemo(
    () => ({
      ally: recommendPicks(draft, index, "ally", candidates),
      enemy: recommendPicks(draft, index, "enemy", candidates),
    }),
    [draft, index, candidates],
  );
  const rankedSwaps = useMemo(
    () => ({
      ally: rankSwaps(draft, index, "ally", candidates),
      enemy: rankSwaps(draft, index, "enemy", candidates),
    }),
    [draft, index, candidates],
  );
  // `rankedSwaps` is already sorted by gain, so the first entry seen for a slot is that slot's best.
  // Searching again here would double the heaviest recompute on the page for the same answer.
  const swapsBySlot = useMemo(() => {
    const bySide: Record<Side, Map<number, Swap>> = { ally: new Map(), enemy: new Map() };
    for (const side of ["ally", "enemy"] as const) {
      for (const swap of rankedSwaps[side]) {
        if (!bySide[side].has(swap.slot)) bySide[side].set(swap.slot, swap);
      }
    }
    return bySide;
  }, [rankedSwaps]);

  const laneSuggestions = useMemo(
    () => ({
      ally: suggestLaneAssignment(draft, index, "ally"),
      enemy: suggestLaneAssignment(draft, index, "enemy"),
    }),
    [draft, index],
  );

  // `heroesQuery` gates the candidate list, so leaving it out let the panels claim "no candidate
  // clears the minimum match count" while the roster was still loading.
  const { isPending, isError } = combineQueryStates(
    heroesQuery,
    heroStatsQuery,
    synergyQuery,
    counterQuery,
    laneCounterQuery,
  );
  const refetchStats = () =>
    Promise.all([
      heroesQuery.refetch(),
      heroStatsQuery.refetch(),
      synergyQuery.refetch(),
      counterQuery.refetch(),
      laneCounterQuery.refetch(),
    ]);

  const totalPicked = allyHeroes.length + enemyHeroes.length;

  const dateSummary = formatDateRange(range[0], range[1]);
  const filterSummary = `${MODE_CONFIG[mode].label}${dateSummary ? ` · ${dateSummary}` : ""}`;
  // Names the filters the curve is read under: the imported match counts only if it passes them, and
  // only games where these duos met in this lane count, so "no souls" alone read as missing data.
  const gamesLabel =
    MODE_CONFIG[mode].matchMode === "ranked,unranked" ? "games" : `${MODE_CONFIG[mode].matchMode} games`;
  const rankLabel =
    sharedFilters.minAverageBadge !== undefined || sharedFilters.maxAverageBadge !== undefined ? " at these ranks" : "";
  const ownLabel = accountIds ? " of yours" : "";
  const emptyCurveLabel = `No ${gamesLabel}${ownLabel}${rankLabel} with this pairing in this lane${dateSummary ? ` ${dateSummary}` : ""}`;

  const draftFromMatch = useCallback(
    (match: ImportedMatch, options?: Options) => {
      for (const side of ["ally", "enemy"] as const) {
        const slots: (number | null)[] = Array(TEAM_SIZE[match.gameMode]).fill(null);
        for (const player of match.players.filter((p) => p.side === side)) slots[player.slot] = player.heroId;
        setSide(side, slots, options);
      }
    },
    [setSide],
  );

  // A link can carry `match=` alone, without the `ally`/`enemy` params a share link writes. Once
  // the metadata arrives, an empty board is filled from it; a board that already holds picks wins.
  // The writes replace the history entry: pushing one would send the back button to the bare
  // `match=` URL, where the empty board re-triggers this effect and traps the button.
  useEffect(() => {
    if (imported === null || totalPicked > 0) return;
    const replace = { history: "replace" } as const;
    const next = modeIncluding(mode, imported.gameMode, imported.matchMode);
    if (next !== mode) setMode(next, replace);
    draftFromMatch(imported, replace);
  }, [imported, totalPicked, mode, setMode, draftFromMatch]);

  /**
   * Puts a fetched match on the board, moving the page to a mode that includes the match: an unranked
   * match under Ranked was filtered out of every number shown for it.
   */
  const adoptMatch = (matchId: number, metadata: RawMatchMetadata) => {
    const match = parseImportedMatch(metadata, 0);
    const next = modeIncluding(mode, match.gameMode, match.matchMode);
    if (next !== mode) setMode(next);
    void setSidesSwapped(null);
    void setImportedMatchId(matchId);
    draftFromMatch(match);
  };

  // The URL already carries the draft, so a reload restores the picks; refetching the match only
  // repopulates the header, player names and badges. Only an explicit load overwrites the board.
  const applyMatch = async (matchId: number, allyTeam: 0 | 1) => {
    const metadata = await queryClient.query(matchMetadataQueryOptions(matchId));
    draftFromMatch(parseImportedMatch(metadata, allyTeam));
  };

  // The id is written only once the fetch succeeds: setting it first left a failed import with
  // `match=<id>` in the URL, so a shared link claimed to reference a match that does not exist.
  const loadMatch = async (matchId: number) => {
    setImportError(null);
    setImporting(true);
    try {
      adoptMatch(matchId, await queryClient.query(matchMetadataQueryOptions(matchId)));
    } catch (error) {
      // A transport failure carries a status and an unreadable message; anything the query threw
      // itself already reads as a sentence and is kept.
      const status = (error as { response?: { status?: number } })?.response?.status;
      const thrown = error instanceof Error ? error.message : "";
      if (status === 404) setImportError(`No match found with ID ${matchId}.`);
      else if (status !== undefined) setImportError(`Could not load match ${matchId}. Please try again.`);
      else setImportError(thrown || `Could not load match ${matchId}.`);
    }
    setImporting(false);
  };

  const flipSides = async () => {
    if (importedMatchId === null) return;
    const swapped = !sidesSwapped;
    void setSidesSwapped(swapped || null);
    await applyMatch(importedMatchId, swapped ? 1 : 0);
  };

  const clearDraft = () => {
    forgetImport();
    clearAll();
  };

  const randomHeroes = () => {
    const teamSize = TEAM_SIZE[gameMode];
    const pool = [...candidates].sort(() => Math.random() - 0.5).slice(0, teamSize * 2);
    forgetImport();
    setSide("ally", pool.slice(0, teamSize));
    setSide("enemy", pool.slice(teamSize));
  };

  /**
   * Seeds the board from a recently played draft, falling back to a shuffle of the roster. Real
   * matches are only drawn for normal mode: Street Brawl games are never used as a seed.
   */
  const randomComp = async () => {
    if (gameMode !== "normal") {
      randomHeroes();
      return;
    }
    setImportError(null);
    setImporting(true);
    let seeded = false;
    try {
      const matches = await queryClient.query(recentMatchesQueryOptions);

      const match = matches[Math.floor(Math.random() * matches.length)];
      if (match) {
        adoptMatch(match.match_id, await queryClient.query(matchMetadataQueryOptions(match.match_id)));
        seeded = true;
      }
    } catch {
      // The fallback below still produces a comp.
    }
    setImporting(false);
    if (!seeded) randomHeroes();
  };

  // The picker stays open on the next empty slot, so a whole draft is a run of picks; it closes when the board is full.
  const pickInto = (heroId: number) => {
    if (!pickerTarget) return;
    setSlot(pickerTarget.side, pickerTarget.slot, heroId);
    setPickerTarget(nextEmptySlot(draft, pickerTarget.side, pickerTarget.slot));
  };

  const openNextSlot = (side: Side) => {
    const slot = nextOpenSlot(side) ?? 0;
    setPickerTarget({ side, slot });
  };

  return (
    <PageShell>
      <PageHeader
        title="Deadlock Team Builder"
        description={
          hasLanes
            ? "Draft a full 6v6, set the three lanes, and read the predicted win rate."
            : "Draft a full Street Brawl 4v4 and read the predicted win rate."
        }
      />

      <Filter.Root>
        <Filter.Account value={accountId} onValueChange={setAccountId} />
        <Filter.ModeWithRank
          value={{ mode, rank: [minRankId, maxRankId] }}
          onValueChange={(next) => {
            if (next.mode !== mode) changeMode(next.mode);
            if (next.rank[0] !== minRankId || next.rank[1] !== maxRankId) {
              void setMinRankId(next.rank[0]);
              void setMaxRankId(next.rank[1]);
            }
          }}
        />
        <Filter.SeasonPatchDate value={period} onValueChange={handlePeriodChange} defaultValue={defaultPeriod} />
        <MatchImportControl
          matchId={importedMatchId}
          isLoading={importQuery.isFetching || importing}
          error={importError ?? importQuery.error?.message}
          onLoad={(id) => void loadMatch(id)}
          onFlipSides={() => void flipSides()}
          onClear={clearDraft}
        />
      </Filter.Root>

      {/* Above the board rather than replacing it: the stats failing says nothing about the draft,
          and swapping the page out would take the user's picks off screen with it. */}
      {isError && (
        <ErrorState
          title="Could not load the draft stats"
          description="Your draft is unchanged. The numbers below need the stats to load."
          onRetry={() => void refetchStats()}
        />
      )}

      {/* The board only needs hero assets, so it stays interactive while the stats load and the
          panels below carry their own skeletons. Blocking the whole page on a full matrix fetch
          would make every filter change feel like a reload. */}
      <Panel className="px-5 py-4">
        <DraftBoard
          controls={controls}
          analysis={analysis}
          imported={imported}
          loading={isPending}
          swaps={swapsBySlot}
          laneSuggestions={laneSuggestions}
          onPick={(side, slot) => setPickerTarget({ side, slot })}
        />
      </Panel>

      {!isError && (
        <>
          {totalPicked === 0 ? (
            <EmptyState
              icon={UsersRoundIcon}
              title="Pick a hero to start"
              action={
                <div className="flex flex-wrap justify-center gap-2">
                  <Button shape="pill" onClick={() => openNextSlot("ally")}>
                    <SearchIcon className="size-3.5" />
                    Add hero
                  </Button>
                  <Button
                    variant="secondary"
                    shape="pill"
                    loading={importing}
                    loadingLabel="Loading a random match"
                    onClick={() => void randomComp()}
                  >
                    {!importing && <DicesIcon className="size-4" />}
                    Random comp
                  </Button>
                </div>
              }
            />
          ) : (
            <>
              {hasLanes && (
                <LaneCards
                  lanes={analysis.lanes}
                  index={index}
                  loading={isPending}
                  soulCurves={soulCurves}
                  curveStatus={soulCurveQuery.isFetching ? "loading" : soulCurveQuery.isError ? "error" : "success"}
                  onCurveRetry={() => void soulCurveQuery.refetch()}
                  emptyCurveLabel={emptyCurveLabel}
                  matchPlayers={imported?.players}
                />
              )}

              {/* Equal-height columns: each panel is its own grid item, so the three stay level
                  however tall their contents run. Three across only from 2xl — each needs ~340px for
                  a hero column plus three numeric ones, and the sidebar takes 256px off the viewport. */}
              <div className="grid gap-3 lg:grid-cols-2 2xl:auto-rows-fr 2xl:grid-cols-3">
                <NextPickPanel
                  gameMode={gameMode}
                  recommendations={recommendations}
                  swaps={rankedSwaps}
                  hasOpenSlot={{ ally: nextOpenSlot("ally") !== null, enemy: nextOpenSlot("enemy") !== null }}
                  loading={isPending}
                  onPick={(side, heroId) => {
                    const slot = nextOpenSlot(side);
                    if (slot !== null) setSlot(side, slot, heroId);
                  }}
                  onApplySwap={(side, swap) => setSlot(side, swap.slot, swap.in)}
                />

                <PairsPanel
                  allyPairs={analysis.allyPairs}
                  enemyPairs={analysis.enemyPairs}
                  index={index}
                  loading={isPending}
                  onOpen={setPairDetail}
                />

                <CounterMatrix analysis={analysis} index={index} loading={isPending} />
              </div>
            </>
          )}
        </>
      )}

      <HeroPicker
        target={pickerTarget}
        draft={draft}
        index={index}
        heroes={playableHeroes}
        onSelect={pickInto}
        onClose={() => setPickerTarget(null)}
      />
      <DetailDialog value={pairDetail} onClose={() => setPairDetail(null)}>
        {(pair) => <PairDetailBody pair={pair} analysis={analysis} index={index} filterSummary={filterSummary} />}
      </DetailDialog>
    </PageShell>
  );
}
