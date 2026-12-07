import { queryOptions } from "@tanstack/react-query";

import { CACHE_DURATIONS } from "~/constants/cache";
import { api } from "~/lib/api";
import type { GameMode } from "~/lib/game-mode";
import type { Side, SoulSample } from "~/lib/team-builder/analysis";
import { lanesOf, slotsOfLane, TEAM_SIZE } from "~/lib/team-builder/lanes";
import { fetchRawMatchMetadata, type RawMatchMetadata } from "~/lib/tracker/match-metadata";

import { queryKeys } from "./query-keys";

export interface ImportedPlayer {
  side: Side;
  slot: number;
  heroId: number;
  accountId: number;
  /** Net worth at each stat sample, for the lane cards' line of what the match actually did. */
  souls: SoulSample[];
}

export interface ImportedMatch {
  gameMode: GameMode;
  /** Undefined for a match outside ranked and unranked (a lobby, a bot game). */
  matchMode: "ranked" | "unranked" | undefined;
  /** Average badge of the team currently shown on each side. */
  badges: { ally?: number; enemy?: number };
  players: ImportedPlayer[];
}

interface RawPlayer {
  account_id: number;
  hero_id: number;
  team: number;
  assigned_lane: number;
  souls: SoulSample[];
}

/** `game_mode` as the match endpoints number it (`ECitadelGameMode`: Normal 1, StreetBrawl 4). */
const GAME_MODE_IDS: Record<GameMode, number> = { normal: 1, street_brawl: 4 };

const gameModeOf = (id: number | undefined): GameMode =>
  id === GAME_MODE_IDS.street_brawl ? "street_brawl" : "normal";

/** `match_mode` as the match endpoints number it (`ECitadelMatchMode`: Unranked 1, Ranked 4). */
const MATCH_MODE_IDS = { unranked: 1, ranked: 4 } as const;

const matchModeOf = (id: number | undefined): ImportedMatch["matchMode"] =>
  id === MATCH_MODE_IDS.ranked ? "ranked" : id === MATCH_MODE_IDS.unranked ? "unranked" : undefined;

/**
 * Lane assignment drives the slot, since slot position *is* the lane on the board. Players the game
 * left unassigned (`assigned_lane` 0, or every player in Street Brawl) fall into whatever slots the
 * lanes did not claim.
 */
function toSlots(players: RawPlayer[], side: Side, gameMode: GameMode): ImportedPlayer[] {
  const placed: (ImportedPlayer | undefined)[] = Array(TEAM_SIZE[gameMode]).fill(undefined);
  const leftovers: RawPlayer[] = [];

  const place = (slot: number, player: RawPlayer) => {
    placed[slot] = { side, slot, heroId: player.hero_id, accountId: player.account_id, souls: player.souls };
  };

  for (const player of players) {
    const laneIndex = lanesOf(gameMode).findIndex((lane) => lane.id === player.assigned_lane);
    const free = laneIndex === -1 ? undefined : slotsOfLane(laneIndex).find((s) => placed[s] === undefined);
    if (free === undefined) {
      leftovers.push(player);
      continue;
    }
    place(free, player);
  }

  for (const player of leftovers) {
    const free = placed.findIndex((p) => p === undefined);
    if (free === -1) break;
    place(free, player);
  }

  return placed.filter((p): p is ImportedPlayer => p !== undefined);
}

/** Applies a board orientation to raw metadata. Pure, so flipping sides costs no request. */
export function parseImportedMatch(metadata: RawMatchMetadata, allyTeam: 0 | 1): ImportedMatch {
  const info = metadata.match_info;
  const raw: RawPlayer[] = (info?.players ?? []).flatMap(({ account_id, hero_id, team, assigned_lane, stats }) =>
    hero_id && hero_id > 0 && team != null
      ? [
          {
            account_id: account_id ?? 0,
            hero_id,
            team,
            assigned_lane: assigned_lane ?? 0,
            souls: (stats ?? []).map((stat) => ({ timeS: stat.time_stamp_s ?? 0, netWorth: stat.net_worth ?? 0 })),
          },
        ]
      : [],
  );
  const enemyTeam = allyTeam === 0 ? 1 : 0;
  const badgeOf = (team: 0 | 1) => (team === 0 ? info?.average_badge_team0 : info?.average_badge_team1) || undefined;
  const gameMode = gameModeOf(info?.game_mode);

  return {
    gameMode,
    matchMode: matchModeOf(info?.match_mode),
    badges: { ally: badgeOf(allyTeam), enemy: badgeOf(enemyTeam) },
    players: [
      ...toSlots(
        raw.filter((p) => p.team === allyTeam),
        "ally",
        gameMode,
      ),
      ...toSlots(
        raw.filter((p) => p.team === enemyTeam),
        "enemy",
        gameMode,
      ),
    ],
  };
}

async function fetchMatchMetadata(matchId: number): Promise<RawMatchMetadata> {
  const metadata = await fetchRawMatchMetadata(matchId);
  if (!metadata?.match_info?.players?.length) throw new Error(`No metadata on record for match ${matchId}`);
  return metadata;
}

/** Ranked, normal game mode: the only combination a random comp is seeded from. */
const RANDOM_MATCH_MODE = MATCH_MODE_IDS.ranked;
const RANDOM_GAME_MODE = GAME_MODE_IDS.normal;

/** Matches fetched in the last ten minutes. The endpoint takes no filters, so modes are cut here. */
export const recentMatchesQueryOptions = queryOptions({
  queryKey: queryKeys.matches.recentlyFetched(),
  queryFn: async () => {
    const response = await api.matches_api.recentlyFetched();
    return response.data.filter(
      (match) => match.match_mode === RANDOM_MATCH_MODE && match.game_mode === RANDOM_GAME_MODE,
    );
  },
  staleTime: CACHE_DURATIONS.FIVE_MINUTES,
});

/**
 * Keyed on the match alone. Which team sits on which side is a view of the same payload, so both
 * orientations share one cache entry and swapping sides never costs a second metadata fetch.
 * Orientation is applied by the caller through `parseImportedMatch`, not by a `select` here: an
 * inline `select` is a new function every render, which defeats React Query's memoisation and hands
 * back a fresh `ImportedMatch` each time.
 */
export function matchMetadataQueryOptions(matchId: number | null) {
  return queryOptions({
    queryKey: queryKeys.matches.importedDraft(matchId),
    queryFn: () => fetchMatchMetadata(matchId as number),
    enabled: matchId !== null,
    retry: false,
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}
