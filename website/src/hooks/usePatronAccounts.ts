import { useQuery } from "@tanstack/react-query";

import { steamAccountsQueryOptions, usePatronStatus } from "~/queries/patron-queries";

const NO_ACCOUNTS: number[] = [];

/**
 * The account ids on a patron's prioritized list, the first added first; empty for everyone else and on the server.
 * A patron counts on the same conditions the tracker gate opens on (`useTrackerHome`): an active membership, or a
 * lapsed one that still has slots.
 */
export function usePatronAccounts(): number[] {
  const { data: status } = usePatronStatus();
  const isPatron = !!status && (status.is_active || status.total_slots > 0);
  const accounts = useQuery({
    ...steamAccountsQueryOptions(),
    enabled: isPatron,
    select: (data) =>
      data.accounts
        .filter((account) => account.deleted_at === null)
        .toSorted((a, b) => a.created_at.localeCompare(b.created_at))
        .map((account) => account.steam_id3),
  });
  return isPatron ? (accounts.data ?? NO_ACCOUNTS) : NO_ACCOUNTS;
}
