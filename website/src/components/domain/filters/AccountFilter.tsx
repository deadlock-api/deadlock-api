import { Crown } from "lucide-react";

import { StringOption, StringSelector } from "~/components/patterns/filter-bar/StringSelector";
import { usePatronAccounts } from "~/hooks/usePatronAccounts";
import { useSteamProfiles } from "~/hooks/useSteamProfiles";

/**
 * Narrows a page's stats to one of the patron's own linked accounts; null for everyone. Patrons only: for anyone else
 * (and on the server) it renders nothing. Its chip has the gold patron edge. The page reads its state from
 * `useAccountFilter`.
 */
export function AccountFilter({
  value,
  defaultValue = null,
  onValueChange,
  label = "Player",
  ...props
}: Omit<React.ComponentProps<typeof StringSelector>, "value" | "defaultValue" | "onValueChange" | "children"> & {
  value?: number | null;
  defaultValue?: number | null;
  onValueChange?: (accountId: number | null) => void;
}) {
  const accounts = usePatronAccounts();
  const { profiles } = useSteamProfiles(accounts);
  if (accounts.length === 0) return null;
  return (
    <StringSelector
      label={label}
      tone="patron"
      icon={<Crown aria-hidden className="size-3.5 text-patron" />}
      value={value === undefined ? undefined : value === null ? "" : String(value)}
      defaultValue={defaultValue === null ? "" : String(defaultValue)}
      onValueChange={(next) => onValueChange?.(next === "" ? null : Number(next))}
      {...props}
    >
      <StringOption value="">Everyone</StringOption>
      {accounts.map((accountId) => (
        <StringOption key={accountId} value={String(accountId)}>
          {profiles[accountId]?.personaname ?? String(accountId)}
        </StringOption>
      ))}
    </StringSelector>
  );
}
