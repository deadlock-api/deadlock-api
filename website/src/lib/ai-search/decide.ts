import {
  MODES,
  PAGE_REGISTRY,
  readsEnemyTeam,
  registeredPage,
  REGIONS,
  type SelectionMode,
  type SelectionTime,
  SORT_DESCRIPTIONS,
  SORT_KEYS,
  TIMES,
} from "~/lib/page-registry";
import type { AiBinding } from "~/lib/worker-env";

import { findMentions, heroTeams, itemTiersOf } from "./entities";
import { type IntentVocabulary, NO_FILTERS, type SearchIntent } from "./intent";

// The search asks a decision model, a classifier, where a question's answer lives: Mercury Decide until Inception
// winds its API down, then Cloudflare's Clef 2 on Workers AI, which takes the same request and gives the same answer.
// Each part of the routing is one multiple-choice question about the visitor's question, answered with a probability
// per choice, which also says how sure the model is. Heroes and items are found in code (`entities.ts`), which is
// certain and instant, and handed to the model as context.

/** From this moment the search asks Clef 2; Mercury's API stops answering after 2026-12-28. */
export const CLEF_FROM = Date.parse("2026-12-20T00:00:00Z");

/** Where Mercury Decide can be asked: the same request and answer, at another address and under another name. */
export interface DecisionProvider {
  name: string;
  url: string;
  model: string;
  /** The environment variable that holds its API key. */
  keyVar: string;
}

/** In the order they are asked: Inception's own API, then OpenRouter's free endpoint when that fails. */
export const DECISION_PROVIDERS: readonly DecisionProvider[] = [
  {
    name: "Inception",
    url: "https://api.inceptionlabs.ai/v1/decisions",
    model: "mercury-decide",
    keyVar: "INCEPTION_API_KEY",
  },
  {
    name: "OpenRouter",
    url: "https://openrouter.ai/api/alpha/decisions",
    model: "inception/mercury-decide:free",
    keyVar: "OPENROUTER_API_KEY",
  },
];

/** Asks one provider; the caller reads the answer and handles its failures (the site and the eval differ there). */
export function requestDecision(
  provider: DecisionProvider,
  key: string,
  body: DecideRequestBody,
  timeoutMs: number,
  fetcher: typeof fetch = fetch,
): Promise<Response> {
  return fetcher(provider.url, {
    method: "POST",
    headers: { Authorization: `Bearer ${key}`, "Content-Type": "application/json" },
    body: JSON.stringify({ model: provider.model, ...body }),
    signal: AbortSignal.timeout(timeoutMs),
  });
}

/**
 * The first answer of the providers that have a key, asked in order: one that fails (no answer, an error status such
 * as an empty balance or an outage) hands the question to the next. `onFailure` hears why each one failed.
 */
export async function decideWithFallback(
  body: DecideRequestBody,
  keys: Readonly<Record<string, string | undefined>>,
  {
    timeoutMs,
    onFailure,
    fetcher = fetch,
  }: { timeoutMs: number; onFailure: (provider: string, why: string) => void; fetcher?: typeof fetch },
): Promise<DecideAnswers | undefined> {
  for (const provider of DECISION_PROVIDERS) {
    const key = keys[provider.keyVar];
    if (!key) {
      onFailure(provider.name, `${provider.keyVar} is not set`);
      continue;
    }
    try {
      const response = await requestDecision(provider, key, body, timeoutMs, fetcher);
      if (response.ok) return ((await response.json()) as { answers: DecideAnswers }).answers;
      // 402 is an empty balance, 429 the provider's own rate limit, 5xx an outage.
      onFailure(provider.name, `answered ${response.status}: ${(await response.text()).slice(0, 300)}`);
    } catch (error) {
      onFailure(provider.name, `did not answer: ${String(error)}`);
    }
  }
  return undefined;
}

/**
 * The search opens a page only when the model gives its best page at least this much and does not pick "none". For
 * Mercury, on 1,000 real questions and 50 off-topic ones ("test", other games, support), this kept every real question
 * and stopped 48 of the off-topic ones.
 */
export const MERCURY_MIN_PAGE_PROBABILITY = 0.5;

/**
 * Clef spreads its probability over pages that are close ("tier list" 0.42, "heroes by rank" 0.37), so 0.5 refused a
 * fifth of the real questions. At 0.3 it opened the right page for 90% of 53 sampled ones, refused 4%, and stopped
 * 49 of the 50 off-topic ones.
 */
export const CLEF_MIN_PAGE_PROBABILITY = 0.3;

/** Clef 2's Workers AI model, and the selector its request repeats. */
const CLEF_MODEL = "@cf/cloudflare/clef-2";

/** Clef 2 through the Workers AI REST API, for the dev server and the eval, which have no binding. */
export function requestClef(
  accountId: string,
  token: string,
  body: DecideRequestBody,
  timeoutMs: number,
  fetcher: typeof fetch = fetch,
): Promise<Response> {
  return fetcher(`https://api.cloudflare.com/client/v4/accounts/${accountId}/ai/run/${CLEF_MODEL}`, {
    method: "POST",
    headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
    body: JSON.stringify({ model: "clef-2", ...body }),
    signal: AbortSignal.timeout(timeoutMs),
  });
}

/** The binding takes no abort signal: the promise's answer, or an error once `ms` pass without one. */
async function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`no answer in ${ms} ms`)), ms);
  });
  try {
    return await Promise.race([promise, late]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Clef 2's answers: through the binding in the Worker, else through the REST API with `CLOUDFLARE_AI_ACCOUNT_ID` and
 * `CLOUDFLARE_AI_TOKEN`. Throws when it does not answer.
 */
async function decideWithClef(
  body: DecideRequestBody,
  ai: AiBinding | undefined,
  vars: Readonly<Record<string, string | undefined>>,
  timeoutMs: number,
  fetcher: typeof fetch,
): Promise<DecideAnswers> {
  if (ai) {
    const run = ai.run(CLEF_MODEL, { model: "clef-2", ...body }) as Promise<{ answers: DecideAnswers }>;
    return (await withTimeout(run, timeoutMs)).answers;
  }
  const accountId = vars.CLOUDFLARE_AI_ACCOUNT_ID;
  const token = vars.CLOUDFLARE_AI_TOKEN;
  if (!accountId || !token)
    throw new Error("no AI binding, and CLOUDFLARE_AI_ACCOUNT_ID or CLOUDFLARE_AI_TOKEN is not set");
  const response = await requestClef(accountId, token, body, timeoutMs, fetcher);
  if (!response.ok) throw new Error(`answered ${response.status}: ${(await response.text()).slice(0, 300)}`);
  return ((await response.json()) as { result: { answers: DecideAnswers } }).result.answers;
}

/** A model's answers, and how sure it has to be of a page for the search to open it. */
export interface Decision {
  answers: DecideAnswers;
  minPageProbability: number;
}

/** The decision for a request: Mercury and its fallback before `CLEF_FROM`, Clef 2 from then on. */
export async function decide(
  body: DecideRequestBody,
  { ai, vars }: { ai?: AiBinding; vars: Readonly<Record<string, string | undefined>> },
  {
    now,
    timeoutMs,
    onFailure,
    fetcher = fetch,
  }: { now: number; timeoutMs: number; onFailure: (provider: string, why: string) => void; fetcher?: typeof fetch },
): Promise<Decision | undefined> {
  if (now < CLEF_FROM) {
    const answers = await decideWithFallback(body, vars, { timeoutMs, onFailure, fetcher });
    return answers && { answers, minPageProbability: MERCURY_MIN_PAGE_PROBABILITY };
  }
  try {
    const answers = await decideWithClef(body, ai, vars, timeoutMs, fetcher);
    return { answers, minPageProbability: CLEF_MIN_PAGE_PROBABILITY };
  } catch (error) {
    onFailure("Clef", String(error));
    return undefined;
  }
}

const NONE = "none";

/** What a classifier does not know about Deadlock but needs to read a player's question. */
function glossary(rankNames: readonly string[]): string {
  return [
    "Deadlock is Valve's 6v6 hero shooter MOBA. The two team sides are the Hidden King and the Archmother.",
    "Souls are the currency (gold, net worth). Troopers are the lane creeps (minions); neutrals are jungle camps.",
    "Street Brawl is a separate 4v4 mode.",
    `Ranks from lowest to highest: ${rankNames.join(", ")}. "elo" means rank; "low elo" is the lowest few ranks, "high elo" the top three.`,
    '"op", "broken", "meta" and "strong" ask how good heroes are; "counter" asks which heroes beat a hero.',
  ].join(" ");
}

const TIME_CRITERIA: Record<SelectionTime, string> = {
  current_patch: "this patch, the current patch, since the last patch, after the update",
  previous_patch: "the previous patch, last patch, before the patch",
  current_season: "this season",
  previous_season: "last season, the previous season",
  last_7_days: "the last week, past 7 days",
  last_30_days: "the last month, past 30 days",
};

const REGION_CRITERIA: Record<(typeof REGIONS)[number], string> = {
  Europe: "Europe, EU",
  Asia: "Asia, SEA, China, Japan, Korea",
  NAmerica: "North America, NA, US, Canada",
  SAmerica: "South America, SA, Brazil",
  Oceania: "Oceania, OCE, Australia",
};

/**
 * Words that must be in the question for a mode to count. The model reads "in eternus" as ranked play, but the rank
 * filter already narrows to ranked lobbies, and a mode the asker did not name would only hide matches.
 */
const MODE_WORDS: Record<SelectionMode, RegExp> = {
  ranked: /\b(ranked|comp|competitive|solo ?q(ueue)?)\b/i,
  unranked: /\b(unranked|casual|normals?|quick ?play)\b/i,
  street_brawl: /\b(street ?brawl|brawl|4v4)\b/i,
};

/** "phantom+", "phantom and up": an open upper end, even where the model also picked Phantom as the top. */
const OPEN_UPWARDS = /\+|\b(and|or) (up|above|higher|better)\b|\bplus\b|\babove\b/i;

/** The heroes and items a question names, found in code before the model is asked. */
export interface QuestionEntities {
  heroes: string[];
  /** Heroes after a "vs": the other team, on the team builder. */
  enemies: string[];
  items: string[];
}

export function questionEntities(question: string, vocabulary: IntentVocabulary): QuestionEntities {
  const { heroes, enemies } = heroTeams(question, vocabulary.heroNames);
  return { heroes, enemies, items: findMentions(question, vocabulary.itemNames).map((mention) => mention.name) };
}

type Criteria = Record<string, string>;

function withNone(criteria: Criteria, none: string): Criteria {
  return { [NONE]: none, ...criteria };
}

/** One choice per registered page, and "none" for a question no page answers. The same for every question. */
const PAGE_CRITERIA = withNone(
  Object.fromEntries(
    PAGE_REGISTRY.map((page) => [page.id, `${page.description}.${page.context ? ` ${page.context}` : ""}`]),
  ),
  "no page of the site shows this: the question is not about Deadlock stats, or is not a question",
);

/** The request without its model, which each provider names differently (`requestDecision` adds it). */
export interface DecideRequestBody {
  state: unknown;
  questions: Record<string, { type: "choice"; instructions: string; criteria: Criteria }>;
}

/** The decision request for a question: one choice for the page, one for each filter. */
export function decideRequestBody(
  question: string,
  entities: QuestionEntities,
  rankNames: readonly string[],
): DecideRequestBody {
  const ranks = Object.fromEntries(rankNames.map((name, i) => [name, `${name}, rank ${i + 1} of ${rankNames.length}`]));
  return {
    state: {
      site: "deadlock-api.com, a stats website for Valve's game Deadlock",
      game: glossary(rankNames),
      question,
      heroes_named: [...entities.heroes, ...entities.enemies],
      items_named: entities.items,
    },
    questions: {
      page: {
        type: "choice",
        instructions: "Which page of the site shows the answer to the question?",
        criteria: PAGE_CRITERIA,
      },
      rank_min: {
        type: "choice",
        instructions: 'The lowest rank the question limits the stats to ("phantom+", "eternus games", "high elo").',
        criteria: withNone(ranks, "the question sets no lower rank limit"),
      },
      rank_max: {
        type: "choice",
        instructions: 'The highest rank the question limits the stats to ("below oracle", "low elo").',
        criteria: withNone(ranks, "the question sets no upper rank limit"),
      },
      mode: {
        type: "choice",
        instructions: "The game mode the question limits the stats to.",
        criteria: withNone(
          { ranked: "ranked games", unranked: "unranked or casual games", street_brawl: "Street Brawl, the 4v4 mode" },
          "the question names no mode",
        ),
      },
      time: {
        type: "choice",
        instructions: "The time window the question limits the stats to.",
        criteria: withNone(TIME_CRITERIA, "the question names no time window"),
      },
      region: {
        type: "choice",
        instructions: "The region the question asks about.",
        criteria: withNone(REGION_CRITERIA, "the question names no region"),
      },
      sort: {
        type: "choice",
        instructions: "The stat the question asks about, or ranks or compares by.",
        criteria: withNone(SORT_DESCRIPTIONS, "the question is about no particular stat"),
      },
    },
  };
}

interface ChoiceAnswer {
  choice: string;
  probabilities: Record<string, number>;
}

/** The part of a decision the search reads. */
export type DecideAnswers = Record<string, ChoiceAnswer | undefined>;

function chosen<T extends string>(answer: ChoiceAnswer | undefined, values: readonly T[]): T | null {
  return answer && values.includes(answer.choice as T) ? (answer.choice as T) : null;
}

/**
 * The decision as an intent: the likeliest page and the filters the question set; no page for a question the model
 * could not place, or gave its best page less than `minPageProbability`.
 */
export function intentFromDecision(
  answers: DecideAnswers,
  question: string,
  entities: QuestionEntities,
  rankNames: readonly string[],
  minPageProbability: number,
): SearchIntent {
  const [best] = Object.entries(answers.page?.probabilities ?? {})
    .filter(([id]) => registeredPage(id) !== undefined)
    .sort((a, b) => b[1] - a[1]);
  // "test", a question about another game: no page at all, rather than the least wrong one.
  const page =
    answers.page?.choice !== NONE && best && best[1] >= minPageProbability ? registeredPage(best[0]) : undefined;
  const mode = chosen(answers.mode, MODES);
  const rankMin = chosen(answers.rank_min, rankNames);
  const rankMax = chosen(answers.rank_max, rankNames);
  // A page that reads an enemy keeps the two sides of "haze vs bebop"; everywhere else both are heroes of the question.
  const twoTeams = page !== undefined && readsEnemyTeam(page);
  return {
    ...NO_FILTERS,
    page: page?.id ?? null,
    heroes: twoTeams ? entities.heroes : [...entities.heroes, ...entities.enemies],
    enemy_heroes: twoTeams ? entities.enemies : [],
    items: entities.items,
    item_tiers: itemTiersOf(question),
    rank_min: rankMin,
    rank_max: rankMax === rankMin && OPEN_UPWARDS.test(question) ? null : rankMax,
    mode: mode && MODE_WORDS[mode].test(question) ? mode : null,
    time: chosen(answers.time, TIMES),
    region: chosen(answers.region, REGIONS),
    sort: chosen(answers.sort, SORT_KEYS),
  };
}
