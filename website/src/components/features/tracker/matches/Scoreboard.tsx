import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { Rank } from "deadlock_api_client";
import { ArrowDown, ArrowUp, Crown, ExternalLink, LogOut, ShieldCheck, UserRound } from "lucide-react";
import { useMemo } from "react";

import { AbilityImage } from "~/components/domain/assets/AbilityImage";
import { BadgeImage } from "~/components/domain/assets/BadgeImage";
import { HeroImage } from "~/components/domain/assets/HeroImage";
import { ItemImage } from "~/components/domain/assets/ItemImage";
import { RankDelta } from "~/components/features/tracker/shared/RankDelta";
import { SERIES_COLORS } from "~/components/patterns/charts/theme";
import { Badge } from "~/components/ui/badge";
import { Box } from "~/components/ui/box";
import { Button } from "~/components/ui/button";
import { CornerBadge } from "~/components/ui/corner-badge";
import { DetailPopover } from "~/components/ui/detail-popover";
import { Heading, useNextHeadingLevel } from "~/components/ui/heading";
import { useSort } from "~/components/ui/hooks/use-sort";
import { Pips } from "~/components/ui/pips";
import { ProgressBar } from "~/components/ui/progress-bar";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "~/components/ui/select";
import { Separator } from "~/components/ui/separator";
import { SortButton } from "~/components/ui/sort-button";
import { Stack } from "~/components/ui/stack";
import { StatusDot } from "~/components/ui/status-dot";
import {
  Table,
  TableBody,
  TableCaption,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  TableRowHeader,
} from "~/components/ui/table";
import { Text } from "~/components/ui/text";
import { Tooltip, TooltipHeader, TooltipStat, TooltipStats, TooltipTarget } from "~/components/ui/tooltip";
import { IS_DEV } from "~/lib/constants";
import { formatShare } from "~/lib/format";
import { type GameMode, hasSoulEconomy } from "~/lib/game-mode";
import { LANES } from "~/lib/team-builder/lanes";
import { TONE_TEXT } from "~/lib/tone";
import { isAnonymousPlayer } from "~/lib/tracker/anonymous-player";
import { type BuildAbility, type BuildItem, playerBuild } from "~/lib/tracker/build";
import { formatMatchDuration } from "~/lib/tracker/compute";
import { isDemoAccount } from "~/lib/tracker/demo";
import {
  anonymousPlayerCount,
  type PlayerContext,
  playerContext,
  type PlayerStatColumn,
  playerStatColumnsFor,
  REVEAL,
  sortScoreboardPlayers,
  statMaxima,
} from "~/lib/tracker/player-stats";
import { TEAMS } from "~/lib/tracker/teams";
import { cn } from "~/lib/utils";
import { heroesQueryOptions, type SlimUpgrade } from "~/queries/asset-queries";
import type { TrackerAbility, TrackerMatchMetadata, TrackerMatchPlayer } from "~/queries/tracker-queries";
import type { Color } from "~/types/general";

import { BuildTimelineDialog } from "./BuildTimelineDialog";
import { COMBAT_METRIC_ORDER, PlayerCombatStats } from "./PlayerCombatStats";
import { TeamStatsDetails } from "./TeamStatsDetails";

function ColumnSortButton({
  label,
  short,
  active,
  direction,
  onClick,
}: {
  label: string;
  short: string;
  active: boolean;
  direction: "asc" | "desc";
  onClick: () => void;
}) {
  return (
    <SortButton
      active={active}
      sortDir={direction}
      align="end"
      size="sm"
      onClick={onClick}
      title={label}
      className="gap-0.5 whitespace-nowrap"
    >
      {short}
      {/* The header shows the short form; the name keeps it and adds the full one. The th carries aria-sort. */}
      {short !== label && <span className="sr-only"> ({label})</span>}
    </SortButton>
  );
}

function StatCell({
  value,
  max,
  label,
  barColor,
  className,
}: {
  value: number;
  max: number;
  label: string;
  barColor: Color;
  className?: string;
}) {
  const width = max > 0 ? Math.round((value / max) * 100) : 0;
  return (
    <TableCell className={cn("relative px-1.5 py-1 text-end tabular-nums", className)}>
      <ProgressBar variant="cell" value={width} max={100} color={barColor} />
      <span className="relative">{label}</span>
    </TableCell>
  );
}

const laneIndex = (player: TrackerMatchPlayer) => {
  const index = LANES.findIndex((lane) => lane.id === player.assigned_lane);
  return index === -1 ? LANES.length : index;
};

/** Whether the player has a rank change, a demotion save or a badge to show beside their name. */
const showsRank = (player: TrackerMatchPlayer) =>
  Boolean(player.rank_delta || player.demotion_protected || player.rank_badge != null);

/** Lane by lane so opponents line up across the two team tables; unassigned players sink to the bottom. */
function byLane(players: TrackerMatchPlayer[]): TrackerMatchPlayer[] {
  return [...players].sort((a, b) => laneIndex(a) - laneIndex(b));
}

/** Unlocking an ability is its first level, and each of its three upgrades adds one. */
const MAX_ABILITY_LEVEL = 4;

function AbilityChip({ entry }: { entry: BuildAbility }) {
  // An ability only enters the history once unlocked, even when its unlock is not recorded.
  const level = Math.min(MAX_ABILITY_LEVEL, entry.upgradedAt.length + 1);
  return (
    <DetailPopover
      label="ability"
      size="icon-xs"
      details={
        <>
          <TooltipHeader title={entry.ability.name} subtitle={`Level ${level} of ${MAX_ABILITY_LEVEL}`} />
          <TooltipStats>
            {entry.unlockedAt != null && <TooltipStat label="Unlocked" value={formatMatchDuration(entry.unlockedAt)} />}
            {entry.upgradedAt.length > 0 && (
              <TooltipStat label="Upgraded" value={entry.upgradedAt.map(formatMatchDuration).join(", ")} />
            )}
            {entry.stacks != null && <TooltipStat label="Stacks" value={entry.stacks.toLocaleString("en-US")} />}
          </TooltipStats>
        </>
      }
    >
      <span className="flex flex-col items-center gap-0.5">
        <span className="relative">
          <AbilityImage abilityId={entry.ability.id} className="size-5" title="" />
          {entry.stacks != null && <StackBadge stacks={entry.stacks} />}
        </span>
        <Pips value={level} max={MAX_ABILITY_LEVEL} label={`Level ${level} of ${MAX_ABILITY_LEVEL}`} />
      </span>
    </DetailPopover>
  );
}

function StackBadge({ stacks }: { stacks: number }) {
  return <CornerBadge>{stacks}</CornerBadge>;
}

function ItemChip({ item }: { item: BuildItem }) {
  return (
    <DetailPopover
      label="item"
      size="icon-xs"
      details={
        <>
          <TooltipHeader
            leading={<ItemImage item={item.upgrade} className="size-8 shrink-0" title="" />}
            title={item.upgrade.name}
            subtitle={item.upgrade.cost != null && `${item.upgrade.cost.toLocaleString("en-US")} souls`}
          />
          <TooltipStats>
            <TooltipStat label="Bought" value={formatMatchDuration(item.boughtAt)} />
            {item.imbuedInto && <TooltipStat label="Imbued into" value={item.imbuedInto.name} />}
            {item.stacks != null && <TooltipStat label="Stacks" value={item.stacks.toLocaleString("en-US")} />}
          </TooltipStats>
        </>
      }
    >
      <span className="relative">
        <ItemImage item={item.upgrade} className="size-5" title="" />
        {item.imbuedInto && (
          <StatusDot color={SERIES_COLORS[5]} ring="surface" className="absolute -inset-e-0.5 -bottom-0.5" />
        )}
        {item.stacks != null && <StackBadge stacks={item.stacks} />}
      </span>
    </DetailPopover>
  );
}

const Divider = () => (
  <Box className="h-4">
    <Separator orientation="vertical" />
  </Box>
);

/** What every player's strip of a scoreboard holds, so the strips share their slots and line up. */
interface StripSlots {
  /** Some player has a rank change, a demotion save or a badge (shown here at phone width). */
  rank: boolean;
  /** Some player spent time dead. */
  dead: boolean;
  /** The combat metrics some player has, in their fixed order. */
  combat: readonly string[];
}

/**
 * The stats the table dropped at this width, spelled out under the player. A phone shows the whole set here,
 * since there is no pointer to open the hover card with, and a wide panel shows only what no column carries. From a
 * medium-width table every stat has a fixed slot in a grid of equal columns, empty where this player has none, so each
 * stat sits in the same column for every player; a phone runs them together to keep the rows short.
 */
function PlayerStatStrip({
  player,
  columns,
  context,
  ranks,
  pregameHeroName,
  slots,
}: {
  player: TrackerMatchPlayer;
  columns: PlayerStatColumn[];
  context: PlayerContext;
  ranks: Rank[];
  pregameHeroName?: string;
  slots: StripSlots;
}) {
  const swapped = player.pregame_hero_id != null && player.pregame_hero_id !== player.hero_id;
  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 pb-1 text-xs text-muted-foreground tabular-nums @md:grid @md:grid-cols-[repeat(auto-fill,minmax(7.5rem,1fr))]">
      {slots.rank && (
        // The name row hands the rank down here at phone width, where the name needs the room more.
        <span className="flex items-center gap-1 @sm:hidden">
          {player.demotion_protected && (
            <ShieldCheck className="size-3" aria-label="Demotion protection prevented a rank drop" />
          )}
          <RankDelta value={player.rank_delta} />
          {player.rank_badge != null && <BadgeImage badge={player.rank_badge} ranks={ranks} size="inline" />}
        </span>
      )}
      {columns.map((column) => (
        <span key={column.key} className={cn("truncate whitespace-nowrap", REVEAL[column.reveal].strip)}>
          <span className="text-foreground">{column.format(column.value(player))}</span> {column.label.toLowerCase()}
        </span>
      ))}
      <span className="truncate">
        <span className="text-foreground">{formatShare(context.killParticipation)}</span> kill participation
      </span>
      {slots.dead &&
        (context.deadForS != null ? (
          <span className="truncate">
            <span className="text-foreground">{formatMatchDuration(context.deadForS)}</span> dead
          </span>
        ) : (
          <span aria-hidden="true" />
        ))}
      <PlayerCombatStats player={player} labels={slots.combat} />
      {swapped && (
        <span className="col-span-full">
          <Badge variant="outline">Swapped from {pregameHeroName ?? `Hero ${player.pregame_hero_id}`}</Badge>
        </span>
      )}
    </div>
  );
}

/** Everything known about one player in the match, whatever the table has room to show. */
function PlayerStatsDetails({
  player,
  name,
  heroName,
  lane,
  context,
  soulEconomy,
}: {
  player: TrackerMatchPlayer;
  name: string;
  heroName?: string;
  lane: (typeof LANES)[number] | undefined;
  context: PlayerContext;
  soulEconomy: boolean;
}) {
  const whole = (value: number) => value.toLocaleString("en-US");
  return (
    <>
      <TooltipHeader
        leading={<HeroImage heroId={player.hero_id} shape="circle" className="size-8 shrink-0" title="" />}
        title={name}
        subtitle={[heroName, player.level > 0 && `Level ${player.level}`, lane && `${lane.name} lane`]
          .filter(Boolean)
          .join(" · ")}
      />
      <TooltipStats>
        <TooltipStat
          label="Kills / deaths / assists"
          value={`${player.kills} / ${player.deaths} / ${player.assists}`}
        />
        <TooltipStat label="Kill participation" value={formatShare(context.killParticipation)} />
        {soulEconomy && <TooltipStat label="Souls" value={whole(player.net_worth)} />}
        {soulEconomy && <TooltipStat label="Souls per minute" value={whole(Math.round(context.soulsPerMin))} />}
        <TooltipStat label="Last hits" value={whole(player.last_hits)} />
        <TooltipStat label="Denies" value={whole(player.denies)} />
        <TooltipStat
          label="Hero damage"
          value={`${whole(player.player_damage)} · ${formatShare(context.damageShare)}`}
        />
        <TooltipStat label="Damage taken" value={whole(player.player_damage_taken)} />
        <TooltipStat label="Objective damage" value={whole(player.boss_damage)} />
        <TooltipStat label="Healing" value={whole(player.player_healing)} />
        {context.deadForS != null && <TooltipStat label="Time dead" value={formatMatchDuration(context.deadForS)} />}
      </TooltipStats>
    </>
  );
}

/** A player the match data lacks: their place in the team, without anything about them. */
function AnonymousPlayerRow({ columnCount }: { columnCount: number }) {
  return (
    <TableBody>
      <TableRow data-plain="">
        <TableCell className="w-8 py-1 ps-2 pe-0">
          <UserRound className="size-6 text-muted-foreground" aria-hidden="true" />
        </TableCell>
        <TableRowHeader colSpan={columnCount - 1} className="py-1 whitespace-normal">
          <Stack gap={0}>
            <Text tone="muted">Anonymous player</Text>
            <Text variant="caption" tone="muted">
              Their stats are private and not part of the team totals.
            </Text>
          </Stack>
        </TableRowHeader>
      </TableRow>
    </TableBody>
  );
}

/** Both teams' end-of-match stats side by side, with the stat bars scaled to the lobby maximum. */
export function Scoreboard({
  match,
  accountId,
  ranks,
  laned,
  gameMode,
  durationS,
  itemsById,
  abilitiesById,
  nameOf,
  viewedAccountId,
  onViewPlayer,
}: {
  match: TrackerMatchMetadata;
  /** The tracked player, whose row stands out; absent when the match is seen on its own. */
  accountId?: number;
  ranks: Rank[];
  laned: boolean;
  /** The match's own mode: Street Brawl grants fixed souls each round, so its scoreboard has no soul stats. */
  gameMode: GameMode;
  durationS: number;
  itemsById: Map<number, SlimUpgrade> | undefined;
  abilitiesById: Map<number, TrackerAbility> | undefined;
  nameOf: (player: TrackerMatchPlayer) => string;
  /** The player the match timeline shows, or null while it shows every kill. */
  viewedAccountId: number | null;
  onViewPlayer: (accountId: number) => void;
}) {
  const soulEconomy = hasSoulEconomy(gameMode);
  const columns = playerStatColumnsFor(gameMode);
  /** Player, portrait, K/D/A, and one cell per stat column. */
  const columnCount = 3 + columns.length;
  /** Without a sort (the empty key) the order is the default; the first press on a column sorts it from the highest. */
  const sort = useSort<string>({ defaultValue: { key: "", dir: "desc" } });
  const sortKey = sort.sortKey === "kda" || columns.some((column) => column.key === sort.sortKey) ? sort.sortKey : null;
  const sortDirection = sort.dir;
  const sortLabel = sortKey === "kda" ? "KDA" : columns.find((column) => column.key === sortKey)?.short;
  const changeSort = sort.toggle;
  const clearSort = () => sort.setSort({ key: "", dir: sortDirection });
  const orderLabel =
    sortKey == null ? `Players in ${laned ? "lane" : "team"} order` : `Restore ${laned ? "lane" : "team"} order`;
  const { data: heroesById } = useQuery({
    ...heroesQueryOptions,
    select: (heroes) => new Map(heroes.map((hero) => [hero.id, hero])),
  });

  const maxima = useMemo(() => statMaxima(match.players), [match]);
  const stripSlots = useMemo<StripSlots>(() => {
    const combat = new Set(match.players.flatMap((player) => player.combat_stats?.metrics.map((m) => m.label) ?? []));
    return {
      rank: match.players.some(showsRank),
      dead: match.players.some((player) => playerContext(match, player, durationS).deadForS != null),
      combat: COMBAT_METRIC_ORDER.filter((label) => combat.has(label)),
    };
  }, [match, durationS]);
  const headingLevel = useNextHeadingLevel();
  const hasWinner = TEAMS.some((team) => team.key === match.winning_team);

  return (
    <div className="grid gap-4 @6xl:grid-cols-2">
      {TEAMS.map((team) => {
        const teamPlayers = match.players.filter((player) => player.team === team.key);
        const players = sortScoreboardPlayers(laned ? byLane(teamPlayers) : teamPlayers, sortKey, sortDirection);
        const won = match.winning_team === team.key;
        const teamKills = teamPlayers.reduce((sum, player) => sum + player.kills, 0);
        const teamSouls = teamPlayers.reduce((sum, player) => sum + player.net_worth, 0);
        return (
          <Stack key={team.key} gap={1.5} className="@container">
            <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
              <Heading as={headingLevel} size="sm">
                {team.name}
              </Heading>
              <span
                className={cn("text-xs font-bold", TONE_TEXT[hasWinner ? (won ? "positive" : "negative") : "muted"])}
              >
                {hasWinner ? (won ? "Victory" : "Defeat") : "Result unavailable"}
              </span>
              {/* The team's totals open the rest of them. */}
              <DetailPopover
                label="team totals"
                size="xs"
                underline="dotted"
                className="ms-auto gap-0 px-1.5 font-normal whitespace-nowrap text-muted-foreground tabular-nums"
                details={
                  <TeamStatsDetails
                    name={team.name}
                    players={teamPlayers}
                    lobbyPlayers={match.players}
                    columns={columns}
                  />
                }
              >
                <span className="font-semibold text-foreground">{teamKills}</span>&nbsp;kills
                {soulEconomy && (
                  <>
                    &nbsp;·&nbsp;
                    <span className="font-semibold text-foreground">{teamSouls.toLocaleString("en-US")}</span>
                    &nbsp;souls
                  </>
                )}
              </DetailPopover>
            </div>
            <Table>
              <TableCaption className="sr-only">{team.name} scoreboard</TableCaption>
              <TableHeader>
                <TableRow className="text-xs text-muted-foreground">
                  <TableHead colSpan={2} className="h-auto py-1 font-normal">
                    <Button
                      variant="ghost"
                      size="xs"
                      aria-disabled={sortKey == null}
                      title={orderLabel}
                      onClick={sortKey ? clearSort : undefined}
                      className="hidden font-normal @lg:inline-flex"
                    >
                      Player
                      {sortKey && <span className="sr-only">, {orderLabel.toLowerCase()}</span>}
                      {sortKey && (
                        <span className="text-xs text-muted-foreground">
                          {sortLabel}
                          {sortDirection === "desc" ? "↓" : "↑"}
                        </span>
                      )}
                    </Button>
                    <div className="flex items-center gap-0.5 @lg:hidden">
                      <Select
                        value={sortKey ?? "default"}
                        onValueChange={(value) => (value === "default" ? clearSort() : changeSort(value))}
                      >
                        <SelectTrigger
                          size="sm"
                          aria-label={`Sort ${team.name} scoreboard`}
                          className="min-w-0 gap-1 px-1.5"
                        >
                          <SelectValue>{sortLabel ?? "Player"}</SelectValue>
                        </SelectTrigger>
                        <SelectContent position="popper" align="start" collisionPadding={16}>
                          <SelectGroup>
                            <SelectItem value="default">{laned ? "Lane" : "Team"} order</SelectItem>
                            <SelectItem value="kda">KDA ratio</SelectItem>
                            {columns.map((column) => (
                              <SelectItem key={column.key} value={column.key}>
                                {column.label}
                              </SelectItem>
                            ))}
                          </SelectGroup>
                        </SelectContent>
                      </Select>
                      {sortKey && (
                        <Button
                          variant="ghost"
                          size="icon-xs"
                          aria-label={`Sort ${team.name} scoreboard ${sortDirection === "desc" ? "lowest" : "highest"} first`}
                          title={sortDirection === "desc" ? "Sort lowest first" : "Sort highest first"}
                          onClick={() => changeSort(sortKey)}
                        >
                          {sortDirection === "desc" ? <ArrowDown /> : <ArrowUp />}
                        </Button>
                      )}
                    </div>
                  </TableHead>
                  <TableHead className="h-auto px-1.5 py-1 text-end font-normal" aria-sort={sort.ariaSort("kda")}>
                    <ColumnSortButton
                      label="KDA ratio"
                      short="K / D / A"
                      active={sortKey === "kda"}
                      direction={sortDirection}
                      onClick={() => changeSort("kda")}
                    />
                  </TableHead>
                  {columns.map((column) => (
                    <TableHead
                      key={column.key}
                      className={cn("h-auto px-1.5 py-1 text-end font-normal", REVEAL[column.reveal].cell)}
                      title={column.label}
                      aria-sort={sort.ariaSort(column.key)}
                    >
                      <ColumnSortButton
                        label={column.label}
                        short={column.short}
                        active={sortKey === column.key}
                        direction={sortDirection}
                        onClick={() => changeSort(column.key)}
                      />
                    </TableHead>
                  ))}
                </TableRow>
              </TableHeader>
              {players.map((player) => {
                const isTracked = player.account_id === accountId;
                const viewed = player.account_id === viewedAccountId;
                const name = nameOf(player);
                const build =
                  itemsById && abilitiesById
                    ? playerBuild(
                        player.items,
                        itemsById,
                        abilitiesById,
                        heroesById?.get(player.hero_id),
                        player.ability_stacks,
                      )
                    : null;
                const finalItems = build?.items.filter((item) => item.soldAt == null) ?? [];
                const lane = laned ? LANES[laneIndex(player)] : undefined;
                const context = playerContext(match, player, durationS);
                return (
                  // One body per player, so hover and clicks cover both of their rows.
                  // oxlint-disable-next-line jsx-a11y/no-noninteractive-element-interactions, jsx-a11y/click-events-have-key-events -- the name button is the keyboard path; the body widens the mouse target
                  <TableBody
                    key={player.account_id}
                    data-interactive
                    data-state={viewed ? "viewed" : isTracked ? "current" : undefined}
                    onClick={() => onViewPlayer(player.account_id)}
                    className={cn(isTracked && "font-medium")}
                  >
                    <TableRow data-plain="">
                      <TableCell className="w-8 py-1 ps-2 pe-0">
                        <DetailPopover
                          label={`${name}'s match stats`}
                          size="icon-xs"
                          details={
                            <PlayerStatsDetails
                              player={player}
                              name={name}
                              heroName={heroesById?.get(player.hero_id)?.name}
                              lane={lane}
                              context={context}
                              soulEconomy={soulEconomy}
                            />
                          }
                        >
                          <span aria-hidden="true" className="relative block size-6">
                            <HeroImage
                              heroId={player.hero_id}
                              shape="circle"
                              ringColor={lane?.color}
                              className="size-6"
                              title=""
                            />
                            {player.level > 0 && (
                              <CornerBadge corner="bottom-end" tone="muted">
                                {player.level}
                              </CornerBadge>
                            )}
                          </span>
                        </DetailPopover>
                      </TableCell>
                      {/* The player's name heads all three rows of their group. */}
                      <TableRowHeader scope="rowgroup" className="w-full max-w-0 py-1">
                        <div className="flex items-center gap-1.5">
                          <Button
                            variant="text"
                            size="inline"
                            fit="truncate"
                            type="button"
                            onClick={(event) => {
                              event.stopPropagation();
                              onViewPlayer(player.account_id);
                            }}
                            aria-pressed={viewed}
                            className="min-h-6 min-w-6 justify-start text-start"
                            title={`Show ${name}'s kills and deaths on the match timeline`}
                          >
                            <span>{name}</span>
                          </Button>
                          {!isTracked &&
                            IS_DEV &&
                            !isDemoAccount(player.account_id) &&
                            !isAnonymousPlayer(player.account_id) && (
                              <Link
                                to="/tracker/players/$accountId"
                                params={{ accountId: String(player.account_id) }}
                                onClick={(event) => event.stopPropagation()}
                                className="inline-flex size-6 shrink-0 items-center justify-center text-muted-foreground hover:text-primary"
                                title="Open player tracker"
                              >
                                <ExternalLink className="size-3" />
                              </Link>
                            )}
                          {player.mvp_rank === 1 && (
                            <Tooltip content="Match MVP">
                              <TooltipTarget className="shrink-0">
                                <Crown className="size-3.5 text-warning" aria-label="Match MVP" />
                              </TooltipTarget>
                            </Tooltip>
                          )}
                          {player.abandon_match_time_s != null && (
                            // The game's flag, not proof they left: flagged players can reconnect and play it out.
                            <Tooltip content={`Abandoned at ${formatMatchDuration(player.abandon_match_time_s)}`}>
                              <TooltipTarget className="shrink-0">
                                <LogOut
                                  className="size-3.5 text-muted-foreground"
                                  aria-label={`Abandoned at ${formatMatchDuration(player.abandon_match_time_s)}`}
                                />
                              </TooltipTarget>
                            </Tooltip>
                          )}
                          {showsRank(player) && (
                            <span className="ms-auto hidden shrink-0 items-center gap-1 ps-1 text-xs font-normal @sm:flex">
                              {player.demotion_protected && (
                                <ShieldCheck
                                  className="size-3.5 text-muted-foreground"
                                  aria-label="Demotion protection prevented a rank drop"
                                />
                              )}
                              <RankDelta value={player.rank_delta} />
                              {player.rank_badge != null && (
                                <BadgeImage badge={player.rank_badge} ranks={ranks} size="inline" />
                              )}
                            </span>
                          )}
                        </div>
                      </TableRowHeader>
                      <TableCell className="px-1.5 py-1 text-end text-muted-foreground tabular-nums">
                        {player.kills} / {player.deaths} / {player.assists}
                      </TableCell>
                      {columns.map((column) => (
                        <StatCell
                          key={column.key}
                          value={column.value(player)}
                          max={maxima[column.key]}
                          label={column.format(column.value(player))}
                          barColor={column.barColor}
                          className={REVEAL[column.reveal].cell}
                        />
                      ))}
                    </TableRow>
                    <TableRow data-plain="">
                      <TableCell colSpan={columnCount} className="py-0 ps-10 whitespace-normal">
                        <PlayerStatStrip
                          player={player}
                          columns={columns}
                          context={context}
                          ranks={ranks}
                          pregameHeroName={heroesById?.get(player.pregame_hero_id ?? 0)?.name}
                          slots={stripSlots}
                        />
                      </TableCell>
                    </TableRow>
                    {build && (
                      <TableRow data-plain="">
                        <TableCell colSpan={columnCount} className="ps-10 pt-0 pb-1.5 whitespace-normal">
                          <div className="flex flex-wrap items-center gap-1">
                            {build.abilities.map((entry) => (
                              <AbilityChip key={entry.ability.id} entry={entry} />
                            ))}
                            {build.abilities.length > 0 && finalItems.length > 0 && <Divider />}
                            {finalItems.map((item) => (
                              <ItemChip key={`${item.upgrade.id}-${item.boughtAt}`} item={item} />
                            ))}
                            {/* At the row's end, so the button is in one place for every player. */}
                            <span className="ms-auto">
                              <BuildTimelineDialog build={build} playerName={name} />
                            </span>
                          </div>
                        </TableCell>
                      </TableRow>
                    )}
                  </TableBody>
                );
              })}
              {Array.from({ length: anonymousPlayerCount(match, team.key, gameMode) }, (_, index) => (
                <AnonymousPlayerRow key={`anonymous-${index}`} columnCount={columnCount} />
              ))}
            </Table>
          </Stack>
        );
      })}
    </div>
  );
}
