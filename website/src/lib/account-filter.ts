/**
 * The fewest matches a row or a chart point needs when the stats are one patron's own (the account filter): a
 * player's matches seldom reach the floors that keep everyone's stats from being noise, so their own show every
 * reading they have.
 */
export const ACCOUNT_MIN_MATCHES = 1;

/** A sample floor for everyone's stats, or `ACCOUNT_MIN_MATCHES` while `accountIds` narrows them to a patron's own. */
export function sampleFloor(floor: number, accountIds: readonly number[] | null | undefined): number {
  return accountIds?.length ? ACCOUNT_MIN_MATCHES : floor;
}
