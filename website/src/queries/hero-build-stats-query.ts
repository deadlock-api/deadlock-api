import { queryOptions } from "@tanstack/react-query";
import type { AnalyticsApiHeroBuildStatsByHeroesRequest, AnalyticsApiItemStatsRequest } from "deadlock_api_client";

import { CACHE_DURATIONS } from "~/constants/cache";
import { sampleFloor } from "~/lib/account-filter";
import { api } from "~/lib/api";
import { BUILD_HISTORY_MIN_MATCHES } from "~/lib/build-history";
import { buildNoteStats, type CopyOrigin } from "~/lib/build-notes";
import { type BuildPerformanceTotals, PERFORMANCE_TOTAL_KEYS } from "~/lib/build-performance";
import { buildAbilityOrder, type BuildItemPurchase, type BuildMeta, type BuildStatRow } from "~/lib/build-stats";
import { API_ORIGIN } from "~/lib/constants";
import { GraphqlHttpError } from "~/lib/graphql";
import { serverApiKeyHeaders } from "~/lib/server-api-key";
import type { HeroBuild } from "~/lib/wasm/hero-build";

import { queryKeys } from "./query-keys";

/** Hero build stats filters for one hero: the website always asks for a single hero. */
export type HeroBuildStatsParams = Omit<AnalyticsApiHeroBuildStatsByHeroesRequest, "heroIds"> & { heroId: number };

function heroBuildStats({ heroId, ...params }: HeroBuildStatsParams, signal?: AbortSignal) {
  return api.analytics_api.heroBuildStatsByHeroes({ ...params, heroIds: String(heroId) }, { signal });
}

export function heroBuildStatsQueryOptions(params: HeroBuildStatsParams) {
  return queryOptions({
    queryKey: queryKeys.analytics.heroBuildStats(params),
    queryFn: async (): Promise<BuildStatRow[]> => {
      const response = await heroBuildStats(params);
      return response.data.map(({ hero_build_id, wins, losses, matches, players }) => ({
        hero_build_id,
        wins,
        losses,
        matches,
        players,
      }));
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/**
 * The hero build stats with the performance totals of every build, by build id. A request of its own: the totals make
 * the query read about three times the data, so the page's list does not wait for them.
 */
export function heroBuildPerformanceQueryOptions(params: HeroBuildStatsParams) {
  return queryOptions({
    queryKey: queryKeys.analytics.heroBuildStats({ ...params, includePerformance: true }),
    queryFn: async (): Promise<Record<number, BuildPerformanceTotals>> => {
      const response = await heroBuildStats({ ...params, includePerformance: true });
      const rows = response.data;
      // An API without the totals leaves them out: those builds have no performance rather than zeros.
      return Object.fromEntries(
        rows.flatMap((row) => {
          if (row.total_kills === undefined || row.total_kills === null) return [];
          const totals = {
            matches: row.matches,
            avg_average_badge: row.avg_average_badge ?? 0,
          } as BuildPerformanceTotals;
          for (const key of PERFORMANCE_TOTAL_KEYS) totals[key] = row[key] ?? 0;
          return [[row.hero_build_id, totals]];
        }),
      );
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/**
 * One build's wins and matches split by `bucket`: `avg_badge` by the match's average badge (tier × 10 + subtier, 0
 * unranked), `duration` in 10-minute steps of match length (the step's start in seconds).
 */
export function buildBucketsQueryOptions(
  params: Omit<HeroBuildStatsParams, "bucket"> & { heroBuildId: number },
  bucket: "avg_badge" | "duration",
) {
  return queryOptions({
    queryKey: [...queryKeys.analytics.heroBuildStats(params), bucket] as const,
    queryFn: async (): Promise<{ bucket: number; wins: number; matches: number }[]> => {
      const response = await heroBuildStats({ ...params, bucket });
      return response.data.map(({ bucket, wins, matches }) => ({ bucket, wins, matches }));
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/** One weekly request serves the table. The dialog also needs buckets below the win-rate threshold for its counts. */
export function buildHistoryQueryOptions({
  heroId,
  heroBuildId,
  filters: { matchMode, minAverageBadge, maxAverageBadge, minDurationS, maxDurationS, accountIds },
  minUnixTimestamp,
  interval,
}: {
  heroId: number;
  heroBuildId?: number;
  filters: BuildPurchaseFilters;
  minUnixTimestamp: number;
  interval: "daily" | "weekly";
}) {
  const request: HeroBuildStatsParams = {
    heroId,
    heroBuildId,
    matchMode,
    minAverageBadge,
    maxAverageBadge,
    minDurationS,
    maxDurationS,
    accountIds,
    minUnixTimestamp,
    bucket: interval === "weekly" ? "start_time_week" : "start_time_day",
    minMatches: heroBuildId === undefined ? sampleFloor(BUILD_HISTORY_MIN_MATCHES, accountIds) : 1,
  };
  return queryOptions({
    queryKey: queryKeys.analytics.heroBuildStats(request),
    queryFn: async ({ signal }) => {
      const { data } = await heroBuildStats(request, signal);
      return data.map(({ hero_build_id, bucket, matches, wins, losses, players }) => ({
        hero_build_id,
        bucket,
        matches,
        wins,
        losses,
        players,
      }));
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/** Builds asked for in one GraphQL request: 100 resolve in about half a second, well inside the complexity limit. */
export const BUILD_META_BATCH = 100;

/** The build ids in request batches, sorted, so the same builds are the same cache entries whatever their order. */
export function buildMetaBatches(buildIds: readonly number[]): number[][] {
  const sorted = [...new Set(buildIds)].sort((a, b) => a - b);
  const batches: number[][] = [];
  for (let i = 0; i < sorted.length; i += BUILD_META_BATCH) batches.push(sorted.slice(i, i + BUILD_META_BATCH));
  return batches;
}

interface GraphqlModCategory {
  name: string | null;
  description: string | null;
  mods: { ability_id: number; annotation: string | null }[] | null;
}

interface GraphqlBuild {
  hero_build: {
    hero_build_id: number;
    name: string;
    description: string | null;
    author_account_id: number;
    version: number;
    last_updated_timestamp: number;
    publish_timestamp: number | null;
    origin_build_id: number;
    language: number;
    tags: number[] | null;
    details: {
      mod_categories: GraphqlModCategory[] | null;
      ability_order: { currency_changes: { ability_id: number; currency_type: number; delta: number }[] | null } | null;
    } | null;
  };
}

/** The original of a copy, as far as telling whether it was generated goes. */
interface GraphqlOrigin {
  hero_build: {
    hero_build_id: number;
    name: string;
    description: string | null;
    details: { mod_categories: GraphqlModCategory[] | null } | null;
  };
}

const BUILD_FIELDS =
  "hero_build{hero_build_id name description author_account_id version last_updated_timestamp publish_timestamp " +
  "origin_build_id language tags " +
  "details{mod_categories{name description mods{ability_id annotation}} ability_order{currency_changes{ability_id currency_type delta}}}}";

const ORIGIN_FIELDS = "hero_build{hero_build_id name description details{mod_categories{mods{ability_id annotation}}}}";

async function graphqlData<T>(query: string, signal: AbortSignal): Promise<Record<string, T[] | null>> {
  const response = await fetch(`${API_ORIGIN}/v1/graphql`, {
    method: "POST",
    headers: { "content-type": "application/json", ...serverApiKeyHeaders() },
    body: JSON.stringify({ query }),
    signal,
  });
  if (!response.ok) throw new GraphqlHttpError(response.status, `${response.status}: ${await response.text()}`);
  const body = (await response.json()) as { data?: Record<string, T[] | null>; errors?: { message: string }[] };
  if (!body.data) throw new Error(body.errors?.[0]?.message ?? "GraphQL returned no data");
  return body.data;
}

function buildCategories(categories: GraphqlModCategory[] | null | undefined) {
  return (categories ?? []).map((category) => ({
    name: category.name ?? "",
    description: category.description?.trim() || null,
    notes: Object.fromEntries(
      (category.mods ?? []).flatMap((mod) => {
        const note = mod.annotation?.trim();
        return note ? [[mod.ability_id, note]] : [];
      }),
    ),
    // An item listed twice in one category is shown once.
    itemIds: [...new Set((category.mods ?? []).map((mod) => mod.ability_id))],
  }));
}

/**
 * The originals of the copies among `builds`, by the copy's id: each as it was when the copy was published (its last
 * version updated before then), so the daily updates of a generator site do not hide a copy that kept it as it was.
 * The original is looked up under the same hero, by its key. They only sharpen the notes' verdict, so a failure leaves
 * the copies without one rather than failing the builds.
 */
async function copyOrigins(
  heroId: number,
  builds: readonly GraphqlBuild["hero_build"][],
  signal: AbortSignal,
): Promise<Map<number, CopyOrigin>> {
  const copies = builds.filter((build) => build.origin_build_id > 0 && build.origin_build_id !== build.hero_build_id);
  const origins = new Map<number, CopyOrigin>();
  if (copies.length === 0) return origins;
  const fields = copies.map(
    (copy) =>
      `c${copy.hero_build_id}: hero_builds(where: {hero_id: ${heroId}, build_id: ${copy.origin_build_id}, ` +
      `max_unix_timestamp: ${copy.publish_timestamp ?? copy.last_updated_timestamp}}, order_by: VERSION, limit: 1) ` +
      `{${ORIGIN_FIELDS}}`,
  );
  try {
    const data = await graphqlData<GraphqlOrigin>(`query HeroBuildOrigins {${fields.join(" ")}}`, signal);
    for (const copy of copies) {
      const origin = data[`c${copy.hero_build_id}`]?.[0]?.hero_build;
      if (!origin) continue;
      origins.set(copy.hero_build_id, {
        buildId: origin.hero_build_id,
        name: origin.name,
        description: origin.description,
        categories: buildCategories(origin.details?.mod_categories),
      });
    }
  } catch (error) {
    if (signal.aborted) throw error;
  }
  return origins;
}

/**
 * The latest version of each build in `buildIds`, by id; a build the API no longer stores maps to null. The builds
 * endpoint takes one id at a time, so one GraphQL request asks for all of them under aliases, and a second one for
 * the originals of the copies among them.
 */
export function heroBuildMetaQueryOptions(heroId: number, buildIds: readonly number[]) {
  return queryOptions({
    queryKey: queryKeys.analytics.heroBuildMeta(heroId, buildIds),
    queryFn: async ({ signal }): Promise<Record<number, BuildMeta | null>> => {
      const fields = buildIds.map(
        (id) =>
          `b${id}: hero_builds(where: {hero_id: ${heroId}, build_id: ${id}, only_latest: true}, limit: 1) {${BUILD_FIELDS}}`,
      );
      const data = await graphqlData<GraphqlBuild>(`query HeroBuildMeta {${fields.join(" ")}}`, signal);
      const builds = buildIds.flatMap((id) => data[`b${id}`]?.[0]?.hero_build ?? []);
      const origins = await copyOrigins(heroId, builds, signal);
      const result: Record<number, BuildMeta | null> = Object.fromEntries(buildIds.map((id) => [id, null]));
      for (const build of builds) {
        const categories = buildCategories(build.details?.mod_categories);
        result[build.hero_build_id] = {
          buildId: build.hero_build_id,
          name: build.name.trim() || `Build ${build.hero_build_id}`,
          authorId: build.author_account_id,
          version: build.version,
          updatedAt: build.last_updated_timestamp,
          publishedAt: build.publish_timestamp ?? null,
          language: build.language,
          // The game pads the list with zeros.
          tags: [...new Set((build.tags ?? []).filter((tag) => tag !== 0))],
          categories,
          abilityOrder: buildAbilityOrder(build.details?.ability_order?.currency_changes),
          noteStats: buildNoteStats(categories, build, origins.get(build.hero_build_id) ?? null),
        };
      }
      return result;
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/** A published build found by its ID alone, as players share it: the hero it is for, null when none has the ID. */
export function heroBuildLookupQueryOptions(buildId: number) {
  return queryOptions({
    queryKey: queryKeys.analytics.heroBuildLookup(buildId),
    queryFn: async ({ signal }): Promise<{ buildId: number; heroId: number; name: string } | null> => {
      const response = await fetch(`${API_ORIGIN}/v1/graphql`, {
        method: "POST",
        headers: { "content-type": "application/json", ...serverApiKeyHeaders() },
        body: JSON.stringify({
          query: `query HeroBuildLookup { hero_builds(where: {build_id: ${buildId}, only_latest: true}, limit: 1) { hero_build { hero_id hero_build_id name } } }`,
        }),
        signal,
      });
      if (!response.ok) throw new GraphqlHttpError(response.status, `${response.status}: ${await response.text()}`);
      const body = (await response.json()) as {
        data?: { hero_builds: { hero_build: { hero_id: number; hero_build_id: number; name: string } }[] | null };
        errors?: { message: string }[];
      };
      if (!body.data) throw new Error(body.errors?.[0]?.message ?? "GraphQL returned no data");
      const build = body.data.hero_builds?.[0]?.hero_build;
      return build ? { buildId: build.hero_build_id, heroId: build.hero_id, name: build.name.trim() } : null;
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/**
 * The items bought by the players who started their matches with `buildId`, from the item stats. Every item with one
 * purchase counts: the panel compares them with the build's own list.
 */
export type BuildPurchaseFilters = Pick<
  AnalyticsApiItemStatsRequest,
  | "gameMode"
  | "matchMode"
  | "minAverageBadge"
  | "maxAverageBadge"
  | "minUnixTimestamp"
  | "maxUnixTimestamp"
  | "minDurationS"
  | "maxDurationS"
  | "accountIds"
>;

export function buildItemPurchasesQueryOptions(buildId: number, params: BuildPurchaseFilters, heroId: number) {
  const request = { ...params, heroIds: String(heroId), heroBuildId: buildId, minMatches: 1 };
  return queryOptions({
    queryKey: queryKeys.analytics.itemStats(request),
    queryFn: async (): Promise<BuildItemPurchase[]> => {
      const response = await api.analytics_api.itemStats(request);
      return response.data.map(({ item_id, wins, matches, avg_buy_time_s, sold, avg_sell_time_s }) => ({
        item_id,
        wins,
        matches,
        avg_buy_time_s,
        sold: sold ?? 0,
        avg_sell_time_s,
      }));
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}

/** The latest version of a published build as the game stores it (`CMsgHeroBuild`), null when none has the ID. */
export function heroBuildGameQueryOptions(buildId: number) {
  return queryOptions({
    queryKey: queryKeys.analytics.heroBuildGame(buildId),
    queryFn: async ({ signal }): Promise<HeroBuild | null> => {
      const search = new URLSearchParams({ build_id: String(buildId), only_latest: "true", limit: "1" });
      const response = await fetch(`${API_ORIGIN}/v1/builds?${search}`, { headers: serverApiKeyHeaders(), signal });
      if (!response.ok) throw new Error(`${response.status}: ${await response.text()}`);
      const builds = (await response.json()) as { hero_build: HeroBuild }[];
      return builds[0]?.hero_build ?? null;
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}
