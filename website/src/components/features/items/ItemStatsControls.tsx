import { parseAsArrayOf, parseAsInteger, parseAsString, parseAsStringLiteral, useQueryState } from "nuqs";

import { ITEM_SLOTS } from "~/components/domain/selectors/ItemSlotSelector";

// The item stats table's column filters and their URL state.

export function useItemTiers() {
  return useQueryState("item_tiers", parseAsArrayOf(parseAsInteger).withDefault([]));
}

export function useItemSlots() {
  return useQueryState("item_slots", parseAsArrayOf(parseAsStringLiteral(ITEM_SLOTS)).withDefault([...ITEM_SLOTS]));
}

/** The Pick Rate column's filter: rows below this normalized pick rate, in percent, are left out. */
export function useItemMinPickRate() {
  return useQueryState("min_pick_rate", parseAsInteger.withDefault(0));
}

/** The Win Rate column's filter: rows below this win rate, in percent, are left out. */
export function useItemMinWinRate() {
  return useQueryState("min_win_rate", parseAsInteger.withDefault(0));
}

/** The table's name search, in the URL like its other filters; replace, so each keystroke is not a history entry. */
export function useItemNameQuery() {
  return useQueryState("item_q", parseAsString.withDefault("").withOptions({ history: "replace" }));
}
