import { useQuery } from "@tanstack/react-query";
import type { AnalyticsApiItemWpaStatsRequest } from "deadlock_api_client";
import { useMemo } from "react";

import { WpaDetails } from "~/components/domain/assets/WpaDetails";
import { Panel, PanelBody, PanelHeader } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Delta } from "~/components/ui/delta";
import { DivergingBar } from "~/components/ui/rate-bar";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "~/components/ui/table";
import { Tooltip, TooltipTarget } from "~/components/ui/tooltip";
import { formatPp, WPA_GRADE_NAMES, wpaBarScale, wpaSignificant } from "~/lib/item-wpa";
import { itemWpaStatsQueryOptions } from "~/queries/item-wpa-query";

/** The request of the panel: one item's WPA in each decile of the buyer's team's win chance. */
export function itemWpaByWinChanceRequest(
  request: AnalyticsApiItemWpaStatsRequest,
  itemId: number,
): AnalyticsApiItemWpaStatsRequest {
  return { ...request, bucket: "win_probability", itemIds: String(itemId) };
}

/**
 * Whether an item helps more when its buyer's team is ahead or behind: its WPA in each tenth of the team's win chance
 * at the moment of purchase, as a band around the value on one scale. Deciles with too few purchases are left out.
 */
export function ItemWpaByWinChance({
  itemId,
  itemName,
  request,
  className,
}: {
  itemId: number;
  itemName: string;
  /** The item's WPA request without a bucket; `undefined` where WPA cannot answer the page's filters. */
  request: AnalyticsApiItemWpaStatsRequest | undefined;
  className?: string;
}) {
  const query = useQuery({
    ...itemWpaStatsQueryOptions(itemWpaByWinChanceRequest(request ?? {}, itemId)),
    enabled: request !== undefined,
  });
  const rows = useMemo(
    () => (query.data ?? []).filter((row) => row.item_id === itemId).sort((a, b) => a.bucket - b.bucket),
    [query.data, itemId],
  );
  const scale = wpaBarScale(rows);

  return (
    <Panel className={className}>
      <PanelHeader
        title={`${itemName} WPA by Win Chance`}
        description="How much more often the buyer's team won, by its chance to win when it bought the item"
      />
      <PanelBody>
        {request === undefined ? (
          <EmptyState variant="inline" title="WPA is not measured for these matches" />
        ) : query.isError && !query.data ? (
          <ErrorState
            variant="inline"
            title={`${itemName} WPA did not load`}
            retrying={query.isFetching}
            onRetry={() => void query.refetch()}
          />
        ) : !query.data ? (
          <LoadingState label="WPA by win chance" variant="skeleton" />
        ) : rows.length === 0 ? (
          <EmptyState variant="inline" title={`Too few ${itemName} purchases to split by win chance`} />
        ) : (
          <Table aria-label={`${itemName} WPA by win chance`} density="compact" className="tabular-nums">
            <TableHeader tone="muted">
              <TableRow>
                <TableHead className="w-1/100 whitespace-nowrap">Win chance</TableHead>
                <TableHead>
                  <span className="sr-only">Range</span>
                </TableHead>
                <TableHead className="w-1/100 text-end">WPA</TableHead>
                <TableHead className="w-1/100 text-end">Purchases</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((wpa) => {
                const range = `${formatPp(wpa.wpa_low)} to ${formatPp(wpa.wpa_high)}`;
                const significant = wpaSignificant(wpa);
                return (
                  <TableRow key={wpa.bucket}>
                    <TableCell className="whitespace-nowrap">
                      {wpa.bucket}–{wpa.bucket + 10}%
                    </TableCell>
                    <TableCell>
                      <DivergingBar
                        value={wpa.wpa}
                        scale={scale}
                        interval={[wpa.wpa_low, wpa.wpa_high]}
                        tone={significant ? undefined : "muted"}
                        label={`Range ${range}`}
                        className="w-full"
                      />
                    </TableCell>
                    <TableCell className="text-end">
                      <Tooltip content={<WpaDetails wpa={wpa} />}>
                        <TooltipTarget
                          underline="dashed"
                          aria-label={`WPA ${formatPp(wpa.wpa)}, ${WPA_GRADE_NAMES[wpa.grade]}`}
                        >
                          <Delta value={wpa.wpa} format="number" unit=" pp" zero="visible" significant={significant} />
                        </TooltipTarget>
                      </Tooltip>
                    </TableCell>
                    <TableCell className="text-end text-muted-foreground">
                      {wpa.purchases.toLocaleString("en-US")}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        )}
      </PanelBody>
    </Panel>
  );
}
