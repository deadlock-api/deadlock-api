/**
 * Telling the builds and item notes people wrote from the ones a tool generated from match stats.
 *
 * Two signs, as the published builds of the 60 days to 2026-12-07 showed them:
 *
 * - A build credits a site that generates builds (`GENERATOR_SITES`) in its name or description: "[tracklock.gg]",
 *   "Made by deadlocklabs.gg". Some of these sites write their notes as prose, which no text check tells from a
 *   person's, so the whole build counts as generated, its copies that keep the credit too. Sites that only host or
 *   export what a player made (Lockbuilds, buildlocker.gg) are not on the list.
 * - Its notes are filled into a stat template: "Pick Rate: 97% | WR: +0%", "Bought in 64% of games, around 12:30.",
 *   "alım %41, kazanma %52". Templates and languages differ from tool to tool, and personal scripts have their own, so
 *   no list of phrases keeps up. What every one shares is the shape: one build repeats a sentence whose numbers change
 *   from item to item. A person rarely writes three notes that differ only in their numbers, and a copied note repeats
 *   its numbers too, so a shape needs three different fillings in one build before it counts. Only stat-like shapes
 *   count: a percentage, a clock time, or two numbers. "sell 1", "sell 2", "sell 3" is an order and "Piece 1/3" a
 *   count. About 3% of the builds carry such a template, and every template that fired in more than one build was a
 *   stat tool's.
 * - It is a barely changed copy of a generated build (`copiedUnchanged`): most of its notes word for word and most of
 *   its items, against the original as it was when copied. Copies drop the credit, and prose notes carry no template:
 *   about 1k such copies in those 60 days, most of them of deadlocklabs.gg builds. A copy that rewrote its notes or
 *   reworked its items is its author's own.
 *
 * The author's Steam account was checked too and left out: the authors of generated builds are mostly ordinary players
 * who copied one, and the accounts that publish them look like copy-mirror bots and streamers who stopped playing,
 * whose notes are people's.
 */

/** Sites whose builds, items and notes are generated from match stats, by the credit their builds carry. */
const GENERATOR_SITES: readonly { pattern: RegExp; name: string }[] = [
  { pattern: /tracklock\.gg/i, name: "tracklock.gg" },
  { pattern: /deadlocklabs\.gg/i, name: "deadlocklabs.gg" },
  { pattern: /deadlocked\.gg/i, name: "deadlocked.gg" },
  { pattern: /lockmeta/i, name: "LockMeta" },
  { pattern: /cursedapple\.gg/i, name: "cursedapple.gg" },
  { pattern: /blitz\.?gg/i, name: "Blitz.gg" },
  { pattern: /buildlock\.io/i, name: "buildlock.io" },
];

/** The generator site a build credits in its name or description, null for none. */
export function generatorSite(...texts: readonly (string | null | undefined)[]): string | null {
  for (const text of texts) {
    if (!text) continue;
    const site = GENERATOR_SITES.find(({ pattern }) => pattern.test(text));
    if (site) return site.name;
  }
  return null;
}

/** A template needs this many different fillings in one build. */
const MIN_FILLINGS = 3;

/** Where a note's parts end: the separators the tools put between their stats, and the end of a sentence. */
const SEGMENT_BREAK = /\s*(?:\||｜|·|•|\n|;|>>|»)\s*|(?<=[.!?])\s+/u;
/** A number with its sign, and the rest of a count ("1/3") with it. */
const NUMBER = /[+\-−±]?\d+(?:[.,]\d+)?(?:\s*\/\s*\d+)?/gu;
const SLOT = "\uE000";

function segments(note: string): { text: string; shape: string }[] {
  return note
    .trim()
    .split(SEGMENT_BREAK)
    .filter((text) => text.length > 0)
    .map((text) => ({ text, shape: text.replace(NUMBER, SLOT) }));
}

function statLike(shape: string): boolean {
  if (!shape.includes(SLOT)) return false;
  return /[%％]/u.test(shape) || shape.includes(`${SLOT}:${SLOT}`) || shape.split(SLOT).length > 2;
}

/** Which of one build's notes are generated: `true` at the index of each note filled into a stat template. */
export function generatedNotes(notes: readonly string[]): boolean[] {
  const parts = notes.map(segments);
  const fillings = new Map<string, Set<string>>();
  for (const { text, shape } of parts.flat()) {
    if (!statLike(shape)) continue;
    const seen = fillings.get(shape) ?? new Set<string>();
    seen.add(text);
    fillings.set(shape, seen);
  }
  return parts.map((note) => note.some(({ shape }) => (fillings.get(shape)?.size ?? 0) >= MIN_FILLINGS));
}

/** The categories of a build, as far as its notes go. */
export type NoteCategories = readonly { itemIds: readonly number[]; notes: Readonly<Record<number, string>> }[];

/** The build a copy was made from, as it was when copied, with what it credits. */
export interface CopyOrigin {
  buildId: number;
  categories: NoteCategories;
  name?: string | null;
  description?: string | null;
}

/** A copy whose notes count as its original's: this share of its notes word for word from it... */
const MIN_KEPT_NOTES = 0.8;
/** ...and this overlap (Jaccard) of its items with it. A copy without notes needs the closer overlap. */
const MIN_ITEM_OVERLAP = 0.6;
const MIN_ITEM_OVERLAP_WITHOUT_NOTES = 0.8;

function itemOverlap(a: ReadonlySet<number>, b: ReadonlySet<number>): number {
  let shared = 0;
  for (const item of a) if (b.has(item)) shared += 1;
  const union = a.size + b.size - shared;
  return union > 0 ? shared / union : 1;
}

/** Whether a copy kept its original nearly as it was: most of its notes word for word, and most of its items. */
export function copiedUnchanged(copy: NoteCategories, origin: NoteCategories): boolean {
  const items = (categories: NoteCategories) => new Set(categories.flatMap((category) => category.itemIds));
  const notes = (categories: NoteCategories) => categories.flatMap((category) => Object.values(category.notes));
  const overlap = itemOverlap(items(copy), items(origin));
  const copyNotes = notes(copy);
  if (copyNotes.length === 0) return overlap >= MIN_ITEM_OVERLAP_WITHOUT_NOTES;
  const originNotes = new Set(notes(origin));
  const kept = copyNotes.filter((note) => originNotes.has(note)).length;
  return overlap >= MIN_ITEM_OVERLAP && kept / copyNotes.length >= MIN_KEPT_NOTES;
}

/** What a build's item notes are made of. */
export interface BuildNoteStats {
  /** Items the build lists, each once. */
  items: number;
  /** Items with a note a person wrote. */
  humanItems: number;
  /** Notes a tool generated: filled into a stat template, or every note of a generator site's build. */
  generated: number;
  /** Every note of the build. */
  notes: number;
  /** The generator site the build credits, null for none. */
  site: string | null;
  /** The generated build this one is a barely changed copy of (and the site that made it, if any); null for none. */
  copyOf: { buildId: number; site: string | null } | null;
}

/**
 * Counts a build's notes from its categories, its name and description for a generator site's credit, and, for a
 * copy, the build it was copied from. An item listed in two categories counts once.
 */
export function buildNoteStats(
  categories: NoteCategories,
  credits: { name?: string | null; description?: string | null } = {},
  origin: CopyOrigin | null = null,
): BuildNoteStats {
  const items = new Set(categories.flatMap((category) => category.itemIds));
  const notes = categories.flatMap((category) =>
    Object.entries(category.notes).map(([itemId, text]) => ({ itemId: Number(itemId), text })),
  );
  const site = generatorSite(credits.name, credits.description);
  const originStats = !site && origin ? buildNoteStats(origin.categories, origin) : null;
  const copyOf =
    origin && originStats && isGeneratedBuild(originStats) && copiedUnchanged(categories, origin.categories)
      ? { buildId: origin.buildId, site: originStats.site }
      : null;
  const generated = site || copyOf ? notes.map(() => true) : generatedNotes(notes.map((note) => note.text));
  const humanItems = new Set(notes.filter((_, index) => !generated[index]).map((note) => note.itemId));
  return {
    items: items.size,
    humanItems: humanItems.size,
    generated: generated.filter(Boolean).length,
    notes: notes.length,
    site,
    copyOf,
  };
}

/** Whether a tool made the build or some of its notes: the AI badge. */
export function isGeneratedBuild(stats: BuildNoteStats): boolean {
  return stats.site !== null || stats.copyOf !== null || stats.generated > 0;
}

/** Share of a build's items with a note a person wrote, 0 to 1. */
export function humanNoteShare(stats: BuildNoteStats): number {
  return stats.items > 0 ? stats.humanItems / stats.items : 0;
}
