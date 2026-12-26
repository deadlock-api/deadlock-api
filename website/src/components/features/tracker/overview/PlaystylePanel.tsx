import { useQuery } from "@tanstack/react-query";

import { PlaystyleRadarPanel } from "~/components/domain/player/PlaystyleRadarPanel";
import { useCompareMetrics } from "~/components/domain/player/useCompareMetrics";
import { SERIES_COLORS } from "~/components/patterns/charts/theme";
import { Panel, PanelBody, PanelHeader } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { MODE_CONFIG } from "~/lib/game-mode";
import type { TrackerFilterValues } from "~/lib/tracker/compute";
import { steamProfileQueryOptions } from "~/queries/steam-queries";

/** The comparison page's playstyle radar for the tracked player alone, on the tracker's filters. */
export function PlaystylePanel({ accountId, filters }: { accountId: number; filters: TrackerFilterValues }) {
  // The metrics behind it cover wins and losses together, as the rank benchmarks do.
  if (filters.result !== "all") {
    return (
      <Panel>
        <PanelHeader size="sm" title="Playstyle" />
        <PanelBody size="sm">
          <EmptyState
            variant="plain"
            className="p-3 md:p-3"
            title="Include wins and losses"
            description="Set the result filter to All to see the playstyle across your selected matches."
          />
        </PanelBody>
      </Panel>
    );
  }
  return <PlaystyleRadar accountId={accountId} filters={filters} />;
}

function PlaystyleRadar({ accountId, filters }: { accountId: number; filters: TrackerFilterValues }) {
  const { gameMode, matchMode } = MODE_CONFIG[filters.mode];
  const { data: profile } = useQuery(steamProfileQueryOptions(accountId));
  const metrics = useCompareMetrics([accountId], {
    gameMode,
    matchMode,
    heroId: filters.heroId,
    minUnixTimestamp: filters.minUnixTimestamp ?? undefined,
    maxUnixTimestamp: filters.maxUnixTimestamp ?? undefined,
  });
  return (
    <PlaystyleRadarPanel
      players={[{ accountId, name: profile?.personaname ?? `Player ${accountId}`, color: SERIES_COLORS[3] }]}
      metrics={metrics}
      gameMode={gameMode}
    />
  );
}
