import { parseAsInteger, useQueryState } from "nuqs";

import { usePatronAccounts } from "~/hooks/usePatronAccounts";

/**
 * The patron-only filter by one of the patron's own accounts, kept in the `account_id` search param. `accountId` is
 * the chosen account only while the visitor is an active patron who has it linked: a shared link or a signed-out
 * patron sees everyone's stats. Pass `accountIds` on to every query of the page whose endpoint takes `account_ids`,
 * and `accountId` / `setAccountId` to `Filter.Account`.
 */
export function useAccountFilter() {
  const [chosen, setAccountId] = useQueryState("account_id", parseAsInteger);
  const accounts = usePatronAccounts();
  const accountId = chosen != null && accounts.includes(chosen) ? chosen : null;
  return {
    accountId,
    accountIds: accountId != null ? [accountId] : undefined,
    setAccountId: (next: number | null) => void setAccountId(next),
  };
}
