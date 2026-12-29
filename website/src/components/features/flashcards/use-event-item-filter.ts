import type { Upgrade } from "deadlock_api_client";
import { useMemo } from "react";

import { isEventItem } from "~/lib/item-roster";
import { useStoredState } from "~/lib/use-stored-state";

/**
 * The "Exclude event items" setting, saved once for every item deck, and `items` with it applied. `hasEventItems` is
 * false while no event runs, when there is nothing to exclude.
 */
export function useEventItemFilter<T extends Pick<Upgrade, "shop_image_webp">>(items: T[]) {
  const [excludeEventItems, setExcludeEventItems] = useStoredState("flashcards:exclude-event-items", () => false, {
    accept: (saved) => typeof saved === "boolean",
  });
  const regular = useMemo(() => items.filter((item) => !isEventItem(item)), [items]);
  return {
    excludeEventItems,
    setExcludeEventItems,
    hasEventItems: regular.length < items.length,
    filtered: excludeEventItems ? regular : items,
  };
}
