import { type BuildNoteStats, humanNoteShare, isGeneratedBuild } from "~/lib/build-notes";
import { wilsonScoreInterval } from "~/lib/wilson";

/** One published build as the hero build stats count it: the build a player had selected when the match started. */
export interface BuildStatRow {
  hero_build_id: number;
  wins: number;
  losses: number;
  matches: number;
  players: number;
}

export interface BuildCategory {
  name: string;
  /** What the author wrote about the category, null without a text. */
  description: string | null;
  itemIds: number[];
  /** The author's note on an item of the category, by item id. */
  notes: Record<number, string>;
}

/** The latest stored version of a published build. */
export interface BuildMeta {
  buildId: number;
  name: string;
  authorId: number;
  version: number;
  /** Unix seconds. */
  updatedAt: number;
  publishedAt: number | null;
  language: number;
  /** The author's tags: style tag ids (`/v1/assets/build-tags`) and the ids of the items and abilities it is about. */
  tags: number[];
  categories: BuildCategory[];
  /** Ability ids, one per point spent, unlocks included: the columns of a skill order grid. */
  abilityOrder: number[];
  /** Who wrote the build and its item notes: a person, or a tool working from match stats (`~/lib/build-notes`). */
  noteStats: BuildNoteStats;
}

export interface BuildRow extends BuildStatRow {
  winRate: number;
  /** 95% Wilson interval of the win rate. */
  interval: readonly [number, number];
  /** Share of all matches played with a tracked build. */
  share: number;
  /** Win rate minus the pooled win rate of every tracked build. */
  vsAverage: number;
  /** `above` / `below` only when the whole interval is on that side of the pooled win rate. */
  verdict: "above" | "below" | "even";
  meta: BuildMeta | null | undefined;
}

export interface BuildSummary {
  builds: number;
  matches: number;
  players: number;
  winRate: number;
  /** The most played build's share of all tracked matches. */
  topShare: number;
}

export function buildRows(stats: readonly BuildStatRow[], meta?: ReadonlyMap<number, BuildMeta | null>): BuildRow[] {
  const matches = stats.reduce((sum, row) => sum + row.matches, 0);
  const wins = stats.reduce((sum, row) => sum + row.wins, 0);
  const pooled = matches > 0 ? wins / matches : 0;
  return stats.map((row) => {
    const winRate = row.matches > 0 ? row.wins / row.matches : 0;
    const interval = wilsonScoreInterval(row.wins, row.matches);
    return {
      ...row,
      winRate,
      interval,
      share: matches > 0 ? row.matches / matches : 0,
      vsAverage: winRate - pooled,
      verdict: interval[0] > pooled ? "above" : interval[1] < pooled ? "below" : "even",
      meta: meta?.get(row.hero_build_id),
    };
  });
}

export function summarizeBuilds(rows: readonly BuildRow[]): BuildSummary {
  const matches = rows.reduce((sum, row) => sum + row.matches, 0);
  const wins = rows.reduce((sum, row) => sum + row.wins, 0);
  const top = rows.reduce((max, row) => Math.max(max, row.matches), 0);
  return {
    builds: rows.length,
    matches,
    // A player who switched builds is counted once per build: an upper bound, not a head count.
    players: rows.reduce((sum, row) => sum + row.players, 0),
    winRate: matches > 0 ? wins / matches : 0,
    topShare: matches > 0 ? top / matches : 0,
  };
}

export interface BuildTrend {
  /** Share of the listed builds' matches in the recent window. */
  recentShare: number;
  recentMatches: number;
  /** Recent share minus the share over the whole range: positive while a build is catching on. */
  change: number;
}

/**
 * How each listed build's share moved in a recent window of the range. Both shares are taken over the same builds,
 * the ones in `rows`, so a build outside the list does not shift them. Empty when the window has no matches.
 */
export function buildTrends(
  rows: readonly BuildRow[],
  recent: readonly Pick<BuildStatRow, "hero_build_id" | "matches">[],
): Map<number, BuildTrend> {
  const recentById = new Map(recent.map((row) => [row.hero_build_id, row.matches]));
  const total = rows.reduce((sum, row) => sum + (recentById.get(row.hero_build_id) ?? 0), 0);
  const trends = new Map<number, BuildTrend>();
  if (total === 0) return trends;
  for (const row of rows) {
    const recentMatches = recentById.get(row.hero_build_id) ?? 0;
    const recentShare = recentMatches / total;
    trends.set(row.hero_build_id, { recentShare, recentMatches, change: recentShare - row.share });
  }
  return trends;
}

export interface BuildItemPresence {
  itemId: number;
  /** How many of the builds list the item. */
  builds: number;
  /** Share of the matches (of builds with known contents) played with a build that lists the item. */
  share: number;
  /** Pooled win rate of the builds that list the item. */
  winRate: number;
  /** That win rate minus the pooled win rate of the builds that do not; null when every build lists it. */
  vsWithout: number | null;
}

/** Which items the played builds list, weighted by how often each build was played, and how those builds won. */
export function buildItemPresence(rows: readonly BuildRow[]): BuildItemPresence[] {
  const known = rows.filter((row) => row.meta);
  const totalMatches = known.reduce((sum, row) => sum + row.matches, 0);
  const totalWins = known.reduce((sum, row) => sum + row.wins, 0);
  const byItem = new Map<number, { builds: number; matches: number; wins: number }>();
  for (const row of known) {
    for (const itemId of buildItemIds(row.meta!)) {
      const acc = byItem.get(itemId) ?? { builds: 0, matches: 0, wins: 0 };
      acc.builds += 1;
      acc.matches += row.matches;
      acc.wins += row.wins;
      byItem.set(itemId, acc);
    }
  }
  return [...byItem]
    .map(([itemId, acc]) => {
      const withoutMatches = totalMatches - acc.matches;
      return {
        itemId,
        builds: acc.builds,
        share: totalMatches > 0 ? acc.matches / totalMatches : 0,
        winRate: acc.wins / acc.matches,
        vsWithout: withoutMatches > 0 ? acc.wins / acc.matches - (totalWins - acc.wins) / withoutMatches : null,
      };
    })
    .sort((a, b) => b.share - a.share || b.builds - a.builds || a.itemId - b.itemId);
}

/**
 * The items that tell the played builds apart: listed by some builds and left out of others (between `minShare` and
 * `1 - minShare` of the matches), the ones whose builds won most against the builds without them first.
 */
export function distinguishingItems(presence: readonly BuildItemPresence[], minShare = 0.1): BuildItemPresence[] {
  return presence
    .filter((item) => item.vsWithout !== null && item.share >= minShare && item.share <= 1 - minShare)
    .sort((a, b) => b.vsWithout! - a.vsWithout! || b.share - a.share || a.itemId - b.itemId);
}

export interface BuildAdherence {
  /** Share of the build's matches whose player followed it. */
  share: number;
  /** Win rate of the matches that followed it, null with too few to tell. */
  winRate: number | null;
  /** Win rate of the build's other matches, null with too few to tell. */
  otherWinRate: number | null;
}

/** A group of a build's matches needs this many for its win rate to be shown: 100% from 2 matches is noise. */
export const MIN_ADHERENCE_MATCHES = 20;

/** How many of a build's matches followed some part of it (`followed`), and how both groups won. */
export function buildAdherence(
  build: { wins: number; matches: number },
  followed: { wins: number; matches: number },
  minMatches = MIN_ADHERENCE_MATCHES,
): BuildAdherence {
  // The two counts come from two requests; a later match can put the part ahead of the whole by a few.
  const matches = Math.min(followed.matches, build.matches);
  const wins = Math.min(followed.wins, build.wins);
  const otherMatches = build.matches - matches;
  return {
    share: build.matches > 0 ? matches / build.matches : 0,
    winRate: matches >= minMatches ? wins / matches : null,
    otherWinRate: otherMatches >= minMatches ? (build.wins - wins) / otherMatches : null,
  };
}

/** The order in which a skill order unlocks the abilities: each ability at its first point. */
export function buildUnlockOrder(order: readonly number[]): number[] {
  return [...new Set(order)];
}

export interface BuildItemUsage {
  itemId: number;
  /** Share of the build's matches in which its players bought the item. */
  boughtRate: number;
  /** Win rate of the build's matches in which the item was bought. */
  winRate: number;
  /** Win rate of the build's matches in which it was not; null with too few of those to tell. */
  winRateWithout: number | null;
  avgBuyTimeS: number;
  /** Share of the purchases that were sold again (not upgraded). */
  soldRate: number;
  /** When the sold ones were sold, on average; 0 when none was. */
  avgSellTimeS: number;
}

/** The matches without an item a win rate without it needs. */
export const MIN_WITHOUT_MATCHES = 10;

/** One item's purchases by the players of one build, as the item stats with a `hero_build_id` count them. */
export interface BuildItemPurchase {
  item_id: number;
  wins: number;
  matches: number;
  avg_buy_time_s: number;
  sold: number;
  avg_sell_time_s: number;
}

/**
 * What a build's players bought, against the build's own wins and matches: every item by id, and the items the build
 * does not list that at least `minRate` of its matches bought, most bought first.
 */
export function buildItemUsage(
  purchases: readonly BuildItemPurchase[],
  build: { wins: number; matches: number },
  listed: readonly number[],
  minRate = 0.2,
  minWithoutMatches = MIN_WITHOUT_MATCHES,
): { byItem: Map<number, BuildItemUsage>; offBuild: BuildItemUsage[] } {
  const { matches } = build;
  const byItem = new Map<number, BuildItemUsage>();
  for (const row of purchases) {
    if (row.matches === 0) continue;
    // The matches without the item are the build's others; a few too many purchases (two endpoints) clamp to none.
    const withoutMatches = Math.max(0, matches - row.matches);
    const withoutWins = Math.max(0, build.wins - row.wins);
    byItem.set(row.item_id, {
      itemId: row.item_id,
      // Two endpoints count the two numbers; a share past 1 would only be their rounding apart.
      boughtRate: matches > 0 ? Math.min(1, row.matches / matches) : 0,
      winRate: row.wins / row.matches,
      winRateWithout: withoutMatches >= minWithoutMatches ? withoutWins / withoutMatches : null,
      avgBuyTimeS: row.avg_buy_time_s,
      soldRate: row.sold / row.matches,
      avgSellTimeS: row.avg_sell_time_s,
    });
  }
  const listedSet = new Set(listed);
  const offBuild = [...byItem.values()]
    .filter((usage) => !listedSet.has(usage.itemId) && usage.boughtRate >= minRate)
    .sort((a, b) => b.boughtRate - a.boughtRate || a.itemId - b.itemId);
  return { byItem, offBuild };
}

/**
 * Whether a build lists every item of `withItems` and none of `withoutItems`. A build whose contents are not known
 * (`meta` missing) cannot qualify while a list is set.
 */
export function buildMatchesItems(
  meta: BuildMeta | null | undefined,
  withItems: readonly number[],
  withoutItems: readonly number[],
): boolean {
  if (withItems.length === 0 && withoutItems.length === 0) return true;
  if (!meta) return false;
  const listed = new Set(buildItemIds(meta));
  return withItems.every((id) => listed.has(id)) && !withoutItems.some((id) => listed.has(id));
}

/** The page's filters on what a build is, rather than on its matches. */
export interface BuildMetaFilters {
  withTags: readonly number[];
  withoutTags: readonly number[];
  /** Null for any language. */
  language: number | null;
  /** Unix seconds: builds last updated before it are left out. Null for any. */
  updatedSince: number | null;
  /**
   * The share of its items, in percent, a build must have notes a person wrote on (generated notes left out); 1 asks
   * for at least one such note. Null for any.
   */
  minNotesPercent: number | null;
  /** Builds a tool generated (the AI badge): left out (`hide`), the only ones listed (`only`), or either (null). */
  generated: GeneratedBuildsFilter | null;
}

export const GENERATED_BUILDS_FILTERS = ["hide", "only"] as const;
export type GeneratedBuildsFilter = (typeof GENERATED_BUILDS_FILTERS)[number];

export const NO_BUILD_META_FILTERS: BuildMetaFilters = {
  withTags: [],
  withoutTags: [],
  language: null,
  updatedSince: null,
  minNotesPercent: null,
  generated: null,
};

export function hasBuildMetaFilters(filters: BuildMetaFilters): boolean {
  return (
    filters.withTags.length > 0 ||
    filters.withoutTags.length > 0 ||
    filters.language !== null ||
    filters.updatedSince !== null ||
    filters.minNotesPercent !== null ||
    filters.generated !== null
  );
}

/**
 * Whether a build carries every tag of `withTags` and none of `withoutTags`, is in `language`, was updated since
 * `updatedSince` and passes the two note filters. A build whose contents are not known (`meta` missing) cannot qualify
 * while a filter is set.
 */
export function buildMatchesMeta(meta: BuildMeta | null | undefined, filters: BuildMetaFilters): boolean {
  if (!hasBuildMetaFilters(filters)) return true;
  if (!meta) return false;
  const tags = new Set(meta.tags);
  return (
    filters.withTags.every((tag) => tags.has(tag)) &&
    !filters.withoutTags.some((tag) => tags.has(tag)) &&
    (filters.language === null || meta.language === filters.language) &&
    (filters.updatedSince === null || meta.updatedAt >= filters.updatedSince) &&
    (filters.minNotesPercent === null ||
      (meta.noteStats.humanItems > 0 && humanNoteShare(meta.noteStats) * 100 >= filters.minNotesPercent)) &&
    (filters.generated === null || isGeneratedBuild(meta.noteStats) === (filters.generated === "only"))
  );
}

/** The shop categories, in the shop's order. */
export const BUILD_SLOTS = ["weapon", "vitality", "spirit"] as const;
export type BuildSlot = (typeof BUILD_SLOTS)[number];
export const BUILD_SLOT_LABEL: Record<BuildSlot, string> = { weapon: "Weapon", vitality: "Vitality", spirit: "Spirit" };

/**
 * What a build's items cost in souls, in all and per shop category. Each listed item counts once at its full price, so
 * a component bought on the way to its upgrade counts too, as it does in the shop. Items `items` does not know (removed
 * from the game) are left out.
 */
export function buildSlotCost(
  meta: BuildMeta,
  items: ReadonlyMap<number, { slot: string; cost: number }>,
): { total: number; bySlot: Record<BuildSlot, number> } {
  const bySlot: Record<BuildSlot, number> = { weapon: 0, vitality: 0, spirit: 0 };
  for (const id of buildItemIds(meta)) {
    const item = items.get(id);
    if (item && item.slot in bySlot) bySlot[item.slot as BuildSlot] += item.cost;
  }
  return { total: bySlot.weapon + bySlot.vitality + bySlot.spirit, bySlot };
}

/** Every item a build lists, once, in the order it first appears. */
export function buildItemIds(meta: BuildMeta): number[] {
  return [...new Set(meta.categories.flatMap((category) => category.itemIds))];
}

/** The localization keys the in-game editor names its default categories with. */
const CATEGORY_KEYS: Record<string, string> = {
  lane: "Laning",
  early: "Early Game",
  earlygame: "Early Game",
  mid: "Mid Game",
  midgame: "Mid Game",
  late: "Late Game",
  lategame: "Late Game",
  situational: "Situational",
};

/** A category's name as the game shows it: "#Citadel_HeroBuilds_EarlyGame" is "Early Game". Unnamed is null. */
/**
 * An author's name in capitals reads as shouting beside the others: "CORE ITEMS" is "Core items". A short one stays,
 * since it is likely an abbreviation ("DPS").
 */
function calmCapitals(name: string): string {
  const letters = name.replace(/[^\p{L}]/gu, "");
  if (letters.length < 4 || letters !== letters.toUpperCase() || letters === letters.toLowerCase()) return name;
  const lower = name.toLocaleLowerCase("en-US");
  return lower.charAt(0).toLocaleUpperCase("en-US") + lower.slice(1);
}

export function buildCategoryName(name: string): string | null {
  const trimmed = name.trim();
  if (!trimmed) return null;
  const key = /^#Citadel_HeroBuilds_(\w+)$/.exec(trimmed)?.[1];
  if (!key) return calmCapitals(trimmed);
  return CATEGORY_KEYS[key.toLowerCase()] ?? key.replace(/([a-z])([A-Z])/g, "$1 $2");
}

interface CurrencyChange {
  ability_id: number;
  currency_type: number;
  delta: number;
}

/** The order of ability points a build spends: a refund (a positive delta) takes back that ability's last point. */
export function buildAbilityOrder(changes: readonly CurrencyChange[] | null | undefined, maxSteps = 16): number[] {
  const order: number[] = [];
  for (const change of changes ?? []) {
    if (change.delta < 0) order.push(change.ability_id);
    else if (change.delta > 0) {
      const last = order.lastIndexOf(change.ability_id);
      if (last !== -1) order.splice(last, 1);
    }
  }
  return order.slice(0, maxSteps);
}

const LANGUAGES: Record<number, string> = {
  0: "English",
  1: "German",
  2: "French",
  3: "Italian",
  4: "Korean",
  5: "Spanish",
  6: "Chinese",
  8: "Russian",
  9: "Thai",
  10: "Japanese",
  11: "Portuguese",
  12: "Polish",
  19: "Czech",
  21: "Turkish",
  22: "Portuguese (Brazil)",
  25: "Ukrainian",
  26: "Spanish (Latin America)",
  27: "Vietnamese",
};

export function buildLanguageName(language: number): string {
  return LANGUAGES[language] ?? "Other";
}
