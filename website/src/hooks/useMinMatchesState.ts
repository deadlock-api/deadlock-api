import { type Options, parseAsInteger, useQueryState } from "nuqs";

import { sampleFloor } from "~/lib/account-filter";

/**
 * A page's minimum-matches filter, in the `key` search param. Its default is `defaultValue` for everyone's stats and
 * `ACCOUNT_MIN_MATCHES` (`~/lib/account-filter`) while `accountIds` narrows them to a patron's own; the URL carries a value only when it differs
 * from the default in force, so turning the account filter on or off moves an untouched filter with it.
 */
export function useMinMatchesState(key: string, defaultValue: number, accountIds: readonly number[] | undefined) {
  const [param, setParam] = useQueryState(key, parseAsInteger);
  const defaultInForce = sampleFloor(defaultValue, accountIds);
  const minMatches = param ?? defaultInForce;
  const setMinMatches = (next: number, options?: Options) => setParam(next === defaultInForce ? null : next, options);
  return { minMatches, setMinMatches, defaultMinMatches: defaultInForce };
}
