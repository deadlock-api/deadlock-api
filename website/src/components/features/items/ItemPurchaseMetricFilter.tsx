import { parseAsStringLiteral, useQueryState } from "nuqs";

import { FilterToggleCell } from "~/components/patterns/filter-bar/FilterCell";
import { SegmentedItem } from "~/components/ui/segmented";

export const PURCHASE_METRICS = ["winrate", "wpa"] as const;
export type PurchaseMetric = (typeof PURCHASE_METRICS)[number];

/** What the purchase analysis plots against purchase time: the win rate or the win probability added (WPA). */
export function useItemPurchaseMetric() {
  const [metric, setMetric] = useQueryState(
    "buy_metric",
    parseAsStringLiteral(PURCHASE_METRICS).withDefault("winrate"),
  );
  return { metric, setMetric };
}

/** The purchase analysis's metric, for the page's filter row. */
export function ItemPurchaseMetricFilter({
  value,
  onValueChange,
}: {
  value: PurchaseMetric;
  onValueChange: (metric: PurchaseMetric) => void;
}) {
  return (
    <FilterToggleCell label="Metric" value={value} defaultValue="winrate" onValueChange={onValueChange}>
      <SegmentedItem value="winrate">Win rate</SegmentedItem>
      <SegmentedItem value="wpa">WPA</SegmentedItem>
    </FilterToggleCell>
  );
}
