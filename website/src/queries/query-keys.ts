import type {
  AnalyticsApiAbilityOrderStatsRequest,
  AnalyticsApiAbilityMaxFirstStatsRequest,
  AnalyticsApiAbilityOrderTreeRequest,
  AnalyticsApiBadgeDistributionRequest,
  AnalyticsApiBuffStatsRequest,
  AnalyticsApiGameStatsRequest,
  AnalyticsApiHeroBanStatsRequest,
  AnalyticsApiHeroBuildStatsByHeroesRequest,
  AnalyticsApiHeroCombStatsRequest,
  AnalyticsApiHeroCountersStatsRequest,
  AnalyticsApiHeroScoreboardRequest,
  AnalyticsApiHeroStatsRequest,
  AnalyticsApiHeroSwapStatsRequest,
  AnalyticsApiHeroSynergiesStatsRequest,
  AnalyticsApiItemPermutationStatsRequest,
  AnalyticsApiItemStatsRequest,
  AnalyticsApiItemWpaStatsRequest,
  AnalyticsApiKillDeathStatsRequest,
  AnalyticsApiLaneMatchupStatsRequest,
  AnalyticsApiLaneSoulCurveRequest,
  AnalyticsApiPlayerPerformanceCurveRequest,
  AnalyticsApiPlayerScoreboardRequest,
  AnalyticsApiPlayerStatsMetricsRequest,
  PlayersApiEnemyStatsRequest,
  PlayersApiMateStatsRequest,
  PlayersApiPlayerHeroStatsRequest,
} from "deadlock_api_client";

import type { TrackerMatchStatsParams } from "./tracker-queries";

/** Where match metadata may come from: GraphQL with the REST endpoint as fallback, or GraphQL alone. */
export type MatchMetadataSource = "any" | "graphql";

export const queryKeys = {
  assets: {
    ranks: () => ["assets-ranks"] as const,
    heroes: () => ["assets-heroes"] as const,
    heroesFull: () => ["assets-heroes-full"] as const,
    /** Retired and unreleased heroes too. */
    heroesAll: () => ["assets-heroes-all"] as const,
    abilities: () => ["assets-items-abilities"] as const,
    abilitiesFull: () => ["assets-items-abilities-full"] as const,
    npcUnits: () => ["assets-npc-units"] as const,
    weapons: () => ["assets-items-weapons"] as const,
    sounds: () => ["assets-sounds"] as const,
    itemUpgrades: () => ["assets-items-upgrades"] as const,
    itemUpgradesFull: () => ["assets-items-upgrades-full"] as const,
    item: (itemId: number) => ["assets-item", itemId] as const,
    rankedSeasons: () => ["assets-ranked-seasons"] as const,
    miscEntities: () => ["assets-misc-entities"] as const,
    itemPricePerTier: () => ["assets-item-price-per-tier"] as const,
    boonLevels: () => ["assets-boon-levels"] as const,
    heroStatBase: (heroId: number) => ["assets-hero-stat-base", heroId] as const,
    itemEffects: () => ["assets-item-effects"] as const,
    heroAbilityScaling: (heroId: number) => ["assets-hero-ability-scaling", heroId] as const,
    buildTags: () => ["assets-build-tags"] as const,
    /** The wasm module that reads and writes game build codes. */
    heroBuildCodec: () => ["assets-hero-build-codec"] as const,
    /** The wasm module that reads, writes and draws crosshairs. */
    crosshairCodec: () => ["assets-crosshair-codec"] as const,
  },
  leaderboard: {
    data: (region: string, heroId?: number | null, leaderboardId?: number | null) =>
      ["api-leaderboard-data", region, heroId, leaderboardId] as const,
  },
  analytics: {
    badgeDistribution: (filter: AnalyticsApiBadgeDistributionRequest) => ["api-badge-distribution", filter] as const,
    abilityOrderStats: (params: AnalyticsApiAbilityOrderStatsRequest) => ["api-ability-order-stats", params] as const,
    abilityOrderTree: (params: AnalyticsApiAbilityOrderTreeRequest) => ["api-ability-order-tree", params] as const,
    abilityMaxFirstStats: (params: AnalyticsApiAbilityMaxFirstStatsRequest) =>
      ["api-ability-max-first-stats", params] as const,
    itemFlowStats: (params: unknown) => ["api-item-flow-stats", params] as const,
    killDeathStats: (filter: AnalyticsApiKillDeathStatsRequest) => ["api-kill-death-stats", filter] as const,
    itemStats: (filter: AnalyticsApiItemStatsRequest) => ["api-item-stats", filter] as const,
    itemWpaStats: (filter: AnalyticsApiItemWpaStatsRequest) => ["api-item-wpa-stats", filter] as const,
    itemPermutationStats: (params: AnalyticsApiItemPermutationStatsRequest) =>
      ["api-item-permutation-stats", params] as const,
    heroStats: (params: AnalyticsApiHeroStatsRequest) => ["api-hero-stats", params] as const,
    heroBanStats: (params: AnalyticsApiHeroBanStatsRequest) => ["api-hero-ban-stats", params] as const,
    heroBuildStats: (params: Omit<AnalyticsApiHeroBuildStatsByHeroesRequest, "heroIds"> & { heroId: number }) =>
      ["api-hero-build-stats", params] as const,
    /** The latest version of each build, `buildIds` sorted so one set of builds is one cache entry. */
    heroBuildMeta: (heroId: number, buildIds: readonly number[]) =>
      ["graphql-hero-build-meta", heroId, buildIds] as const,
    /** One build by its ID alone, to find the hero it is for. */
    heroBuildLookup: (buildId: number) => ["graphql-hero-build-lookup", buildId] as const,
    /** One build as the game stores it, to copy as a game build code. */
    heroBuildGame: (buildId: number) => ["api-hero-build-game", buildId] as const,
    heroSwapStats: (params: AnalyticsApiHeroSwapStatsRequest) => ["api-hero-swap-stats", params] as const,
    heroTierInputs: (stats: AnalyticsApiHeroStatsRequest, bans: AnalyticsApiHeroBanStatsRequest | null) =>
      ["hero-tier-inputs", stats, bans] as const,
    heroSynergyStats: (params: AnalyticsApiHeroSynergiesStatsRequest) => ["api-hero-synergy-stats", params] as const,
    heroCounterStats: (params: AnalyticsApiHeroCountersStatsRequest) => ["api-hero-counter-stats", params] as const,
    heroCombStats: (params: AnalyticsApiHeroCombStatsRequest) => ["api-hero-comb-stats", params] as const,
    laneMatchupStats: (params: AnalyticsApiLaneMatchupStatsRequest) => ["api-lane-matchup-stats", params] as const,
    laneSoulCurve: (params: AnalyticsApiLaneSoulCurveRequest) => ["api-lane-soul-curve", params] as const,
    /** The heroes analytics views' own, packed copies of /hero-stats: other pages cache the same requests as rows. */
    heroChartStats: (
      view: "over-time" | "by-duration" | "by-rank" | "by-experience",
      params: AnalyticsApiHeroStatsRequest,
    ) => ["api-hero-chart-stats", view, params] as const,
    /** Packed hero pair win records: the matchup views read nothing else of the synergy and counter responses. */
    heroSynergyWins: (params: AnalyticsApiHeroSynergiesStatsRequest) => ["api-hero-synergy-wins", params] as const,
    heroCounterWins: (params: AnalyticsApiHeroCountersStatsRequest) => ["api-hero-counter-wins", params] as const,
    gameStats: (params: AnalyticsApiGameStatsRequest) => ["api-game-stats", params] as const,
    buffStats: (params: AnalyticsApiBuffStatsRequest) => ["api-buff-stats", params] as const,
    playerPerformanceCurve: (params: AnalyticsApiPlayerPerformanceCurveRequest) =>
      ["api-player-performance-curve", params] as const,
    playerScoreboard: (params: AnalyticsApiPlayerScoreboardRequest) => ["api-player-scoreboard", params] as const,
    playerStatsMetrics: (params: AnalyticsApiPlayerStatsMetricsRequest) =>
      ["api-player-stats-metrics", params] as const,
    heroScoreboard: (params: AnalyticsApiHeroScoreboardRequest) => ["api-hero-scoreboard", params] as const,
    playerHeroBuilds: (accountId: number, heroId: number, minUnixTimestamp?: number, maxUnixTimestamp?: number) =>
      ["api-player-hero-builds", accountId, heroId, minUnixTimestamp ?? null, maxUnixTimestamp ?? null] as const,
  },
  matches: {
    importedDraft: (matchId: number | null) => ["api-imported-draft", matchId] as const,
    recentlyFetched: () => ["api-recently-fetched-matches"] as const,
    heroPlayer: (matchId: number, heroId: number) => ["match-hero-player", matchId, heroId] as const,
  },
  steam: {
    profiles: (batch: number[]) => ["steam-profiles", batch] as const,
    profile: (accountId: number | undefined) => ["steam-profile", accountId] as const,
    name: (region: string, accountId: string) => ["steam-name", region, accountId] as const,
    search: (query: string) => ["steam-search", query] as const,
  },
  streamkit: {
    availableVariables: () => ["streamkit-available-variables"] as const,
    preview: (url: string) => ["streamkit-preview", url] as const,
    stats: (
      region: string,
      accountId: string,
      variables: readonly string[],
      extraArgs: Readonly<Record<string, string>>,
    ) => ["streamkit-stats", region, accountId, variables, extraArgs] as const,
    versions: () => ["streamkit-widget-versions"] as const,
  },
  map: (clientVersion?: number) => ["assets-map", clientVersion ?? "latest"] as const,
  players: {
    matchHistory: (accountId: number) => ["api-player-match-history", accountId] as const,
    rank: (accountId: number) => ["api-player-rank", accountId] as const,
    rankBatch: (accountIds: number[]) => ["api-player-rank-batch", accountIds] as const,
    heroStats: (params: PlayersApiPlayerHeroStatsRequest) => ["api-player-hero-stats", params] as const,
    mateStats: (params: PlayersApiMateStatsRequest) => ["api-player-mate-stats", params] as const,
    enemyStats: (params: PlayersApiEnemyStatsRequest) => ["api-player-enemy-stats", params] as const,
    matchMetadata: (matchId: number, source: MatchMetadataSource = "any") =>
      ["api-tracker-match-metadata", matchId, source] as const,
    matchSummary: (matchId: number) => ["api-match-summary", matchId] as const,
    matchTeams: (matchIds: readonly number[]) => ["api-tracker-match-teams", matchIds] as const,
    matchStats: (params: TrackerMatchStatsParams) => ["api-tracker-match-stats", params] as const,
    itemStats: (params: TrackerMatchStatsParams) => ["api-tracker-item-stats", params] as const,
    itemPairStats: (params: TrackerMatchStatsParams) => ["api-tracker-item-pair-stats", params] as const,
    abilities: () => ["api-tracker-abilities"] as const,
    ingestStatus: (accountId: number) => ["api-player-ingest-status", accountId] as const,
    yearRecap: (accountId: number, year: number) => ["api-player-year-recap", accountId, year] as const,
  },
  lake: {
    manifest: () => ["lake-manifest"] as const,
    /** A `/v1/sql` query of the data explorer, by its exact text. */
    sql: (query: string) => ["lake-sql", query] as const,
  },
  patron: {
    all: ["patron"] as const,
    status: () => [...queryKeys.patron.all, "status"] as const,
    steamAccounts: () => [...queryKeys.patron.all, "steam-accounts"] as const,
    botFriendStatus: (steamId3: number) => [...queryKeys.patron.all, "bot-friend", steamId3] as const,
  },
} as const;
