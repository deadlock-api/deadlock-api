import type { ItemWpaStats } from "deadlock_api_client";

import { TooltipHeader, TooltipStat, TooltipStats } from "~/components/ui/tooltip";
import { formatPp, WPA_GRADE_NAMES } from "~/lib/item-wpa";

/** What stands behind an item's WPA, for its tooltip: the grade, the range and the purchases. */
export function WpaDetails({ wpa }: { wpa: ItemWpaStats }) {
  return (
    <>
      <TooltipHeader title={WPA_GRADE_NAMES[wpa.grade]} subtitle="Win probability added" />
      <TooltipStats>
        <TooltipStat label="WPA" value={formatPp(wpa.wpa)} />
        <TooltipStat label="Range" value={`${formatPp(wpa.wpa_low)} to ${formatPp(wpa.wpa_high)}`} />
        <TooltipStat label="Purchases" value={wpa.purchases.toLocaleString("en-US")} />
      </TooltipStats>
    </>
  );
}
