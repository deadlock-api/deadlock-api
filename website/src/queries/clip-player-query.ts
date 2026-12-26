import { queryOptions } from "@tanstack/react-query";

import { CACHE_DURATIONS } from "~/constants/cache";
import { graphql } from "~/lib/graphql";

import { queryKeys } from "./query-keys";

/** The player who was on `heroId` in a match (a hero is played once per match); null when they are not on record. */
export function clipPlayerQueryOptions(matchId: number, heroId: number) {
  return queryOptions({
    queryKey: queryKeys.matches.heroPlayer(matchId, heroId),
    queryFn: async () => {
      const { match_players: rows } = await graphql.query({
        match_players: {
          __args: { where: { match_id: { eq: matchId }, hero_id: { eq: heroId } }, limit: 1 },
          account_id: true,
          steam: { personaname: true },
        },
      });
      const player = rows[0];
      // Account 0 stands for every anonymous player.
      return player?.account_id ? { accountId: player.account_id, name: player.steam?.personaname ?? null } : null;
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}
