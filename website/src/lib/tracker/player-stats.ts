import { type GameMode, hasSoulEconomy } from "~/lib/game-mode";
import { TEAM_SIZE } from "~/lib/team-builder/lanes";
import type { TrackerMatchMetadata, TrackerMatchPlayer } from "~/queries/tracker-queries";
import type { Color } from "~/types/general";

import { timeDeadInMatch } from "./fights";

/** One scoreboard measure, told apart from the others by the width at which the table can afford it. */
export interface PlayerStatColumn {
  key: string;
  /** Column header, kept to a few characters so eight of them fit a half-width panel. */
  short: string;
  /** What the header abbreviates, for the header's title and the hover card. */
  label: string;
  value: (player: TrackerMatchPlayer) => number;
  format: (value: number) => string;
  /** The fill drawn behind the value in the cell, as a CSS color. */
  barColor: Color;
  /** Container width the column appears at; narrower panels list it under the player instead. */
  reveal: keyof typeof REVEAL;
}

/**
 * Paired visibility: every column the table drops at a given width is listed under the player's name instead,
 * so the stats stay reachable on a phone, where there is no pointer to hover with.
 */
export const REVEAL = {
  always: { cell: "", strip: "hidden" },
  sm: { cell: "hidden @sm:table-cell", strip: "@sm:hidden" },
  md: { cell: "hidden @md:table-cell", strip: "@md:hidden" },
  lg: { cell: "hidden @lg:table-cell", strip: "@lg:hidden" },
} as const;

const whole = (value: number) => Math.round(value).toLocaleString("en-US");

/** Damage runs to five digits, which no half-width panel can spare eight times over. */
export function compactNumber(value: number): string {
  if (value < 1000) return String(Math.round(value));
  const thousands = value / 1000;
  return `${thousands >= 10 ? Math.round(thousands) : thousands.toFixed(1)}k`;
}

export const PLAYER_STAT_COLUMNS: PlayerStatColumn[] = [
  {
    key: "souls",
    short: "Souls",
    label: "Souls",
    value: (player) => player.net_worth,
    format: whole,
    barColor: "var(--chart-3)",
    reveal: "always",
  },
  {
    key: "damage",
    short: "Dmg",
    label: "Hero damage",
    value: (player) => player.player_damage,
    format: compactNumber,
    barColor: "var(--chart-5)",
    reveal: "sm",
  },
  {
    key: "lastHits",
    short: "LH",
    label: "Last hits",
    value: (player) => player.last_hits,
    format: whole,
    barColor: "var(--chart-4)",
    reveal: "md",
  },
  {
    key: "denies",
    short: "DN",
    label: "Denies",
    value: (player) => player.denies,
    format: whole,
    barColor: "var(--chart-4)",
    reveal: "md",
  },
  {
    key: "damageTaken",
    short: "Taken",
    label: "Damage taken",
    value: (player) => player.player_damage_taken,
    format: compactNumber,
    barColor: "var(--chart-6)",
    reveal: "lg",
  },
  {
    key: "bossDamage",
    short: "Obj",
    label: "Objective damage",
    value: (player) => player.boss_damage,
    format: compactNumber,
    barColor: "var(--chart-8)",
    reveal: "lg",
  },
  {
    key: "healing",
    short: "Heal",
    label: "Healing",
    value: (player) => player.player_healing,
    format: compactNumber,
    barColor: "var(--chart-7)",
    reveal: "lg",
  },
];

/** The columns a match's mode shows: Street Brawl grants fixed souls each round, so it has no souls column. */
export function playerStatColumnsFor(gameMode: GameMode): PlayerStatColumn[] {
  return hasSoulEconomy(gameMode)
    ? PLAYER_STAT_COLUMNS
    : PLAYER_STAT_COLUMNS.filter((column) => column.key !== "souls");
}

/** Sort one team's scoreboard without reordering cached match data. */
export function sortScoreboardPlayers(
  players: TrackerMatchPlayer[],
  key: string | null,
  direction: "asc" | "desc",
): TrackerMatchPlayer[] {
  const value =
    key === "kda"
      ? (player: TrackerMatchPlayer) => (player.kills + player.assists) / Math.max(1, player.deaths)
      : PLAYER_STAT_COLUMNS.find((column) => column.key === key)?.value;
  if (!value) return [...players];
  const sign = direction === "asc" ? 1 : -1;
  return [...players].sort((a, b) => sign * (value(a) - value(b)) || a.account_id - b.account_id);
}

/**
 * How many of a team's players the match data leaves out. Matches are stored without the players who hid their account
 * from Valve's match data, so a matchmade team that comes up short has that many anonymous players.
 */
export function anonymousPlayerCount(
  match: Pick<TrackerMatchMetadata, "matchmade" | "players">,
  team: string,
  gameMode: GameMode,
): number {
  if (!match.matchmade) return 0;
  return Math.max(0, TEAM_SIZE[gameMode] - match.players.filter((player) => player.team === team).length);
}

/** The lobby's best in each column, which the row bars are drawn against. */
export function statMaxima(players: TrackerMatchPlayer[]): Record<string, number> {
  const maxima: Record<string, number> = {};
  for (const column of PLAYER_STAT_COLUMNS) {
    let max = 0;
    for (const player of players) max = Math.max(max, column.value(player));
    maxima[column.key] = max;
  }
  return maxima;
}

/** What a player did that no single column holds, worked out against their team and the match length. */
export interface PlayerContext {
  /** Share of the team's kills the player took part in, in `[0,1]`. */
  killParticipation: number;
  /** Share of the team's hero damage, in `[0,1]`. */
  damageShare: number;
  soulsPerMin: number;
  /** Seconds spent waiting to respawn, or null when the match records no deaths for them. */
  deadForS: number | null;
}

export function playerContext(
  match: TrackerMatchMetadata,
  player: TrackerMatchPlayer,
  durationS: number,
): PlayerContext {
  let teamKills = 0;
  let teamDamage = 0;
  for (const mate of match.players) {
    if (mate.team !== player.team) continue;
    teamKills += mate.kills;
    teamDamage += mate.player_damage;
  }
  const deaths = match.deaths.find((row) => row.account_id === player.account_id);
  return {
    killParticipation: teamKills > 0 ? (player.kills + player.assists) / teamKills : 0,
    damageShare: teamDamage > 0 ? player.player_damage / teamDamage : 0,
    soulsPerMin: durationS > 0 ? player.net_worth / (durationS / 60) : 0,
    deadForS: deaths ? deaths.death_details.reduce((sum, death) => sum + timeDeadInMatch(death, durationS), 0) : null,
  };
}
