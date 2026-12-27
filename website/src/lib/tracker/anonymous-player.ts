/**
 * The id a match view tells its players apart by. The API gives every player who opted out of tracking account id 0,
 * and a match can have several, so those get their negated player slot, which no account has.
 */
export function matchAccountId(player: { account_id?: number | null; player_slot?: number | null }): number {
  return player.account_id || -(player.player_slot ?? 0);
}

/** Whether a match view's account id stands for a player who opted out of tracking. */
export const isAnonymousPlayer = (accountId: number) => accountId <= 0;
