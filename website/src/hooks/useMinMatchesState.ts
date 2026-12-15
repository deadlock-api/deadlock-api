import { type Options, parseAsInteger, useQueryState } from "nuqs";

/**
 * The fewest matches a row needs when the stats are one patron's own (`useAccountFilter`): a player's matches seldom
 * reach the floor that keeps everyone's stats from being noise, so their own show every row they have.
 */
export const ACCOUNT_MIN_MATCHES = 1;

/**
 * A page's minimum-matches filter, in the `key` search param. Its default is `defaultValue` for everyone's stats and
 * `ACCOUNT_MIN_MATCHES` while `accountIds` narrows them to a patron's own; the URL carries a value only when it differs
 * from the default in force, so turning the account filter on or off moves an untouched filter with it.
 */
export function useMinMatchesState(key: string, defaultValue: number, accountIds: readonly number[] | undefined) {
  const [param, setParam] = useQueryState(key, parseAsInteger);
  const defaultInForce = accountIds ? ACCOUNT_MIN_MATCHES : defaultValue;
  const minMatches = param ?? defaultInForce;
  const setMinMatches = (next: number, options?: Options) => setParam(next === defaultInForce ? null : next, options);
  return { minMatches, setMinMatches, defaultMinMatches: defaultInForce };
}
