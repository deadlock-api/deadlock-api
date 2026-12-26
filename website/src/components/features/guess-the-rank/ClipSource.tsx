import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";

import { PlayerLink } from "~/components/domain/player/PlayerLink";
import { KeyValue, KeyValueList } from "~/components/ui/key-value";
import { NoValue } from "~/components/ui/no-value";
import { Skeleton } from "~/components/ui/skeleton";
import { TextLink } from "~/components/ui/text-link";
import { clipPlayerQueryOptions } from "~/queries/clip-player-query";

/** Where a guessed clip is from: its player and match, each linked. Only an answer knows the match. */
export function ClipSource({ matchId, heroId }: { matchId: number; heroId: number }) {
  const { data: player, isPending } = useQuery(clipPlayerQueryOptions(matchId, heroId));
  return (
    <KeyValueList>
      <KeyValue
        label="Player"
        value={
          isPending ? (
            <Skeleton className="inline-block h-3 w-24 align-middle" />
          ) : player ? (
            <PlayerLink accountId={player.accountId}>{player.name ?? undefined}</PlayerLink>
          ) : (
            <NoValue label="Unknown player" />
          )
        }
      />
      <KeyValue
        label="Match"
        value={
          <TextLink asChild tone="inherit">
            <Link to="/matches/$matchId" params={{ matchId: String(matchId) }}>
              {matchId}
            </Link>
          </TextLink>
        }
      />
    </KeyValueList>
  );
}
