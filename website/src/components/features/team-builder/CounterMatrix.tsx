import { ArrowLeftRightIcon } from "lucide-react";
import { useState } from "react";

import { Panel, PanelBody, PanelHeader } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { SkeletonRows } from "~/components/patterns/states/Skeletons";
import { Button } from "~/components/ui/button";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import { type DraftAnalysis, type StatsIndex, transposeMatchups } from "~/lib/team-builder/analysis";
import { autoScale } from "~/lib/team-builder/format";

import { CounterChart } from "./CounterChart";
import { MatchupGrid } from "./MatchupGrid";

interface CounterMatrixProps {
  analysis: DraftAnalysis;
  index: StatsIndex;
  loading: boolean;
}

export function CounterMatrix({ analysis, index, loading }: CounterMatrixProps) {
  const [swapped, setSwapped] = useState(false);
  const [view, setView] = useState<"chart" | "matrix">("chart");
  const [selected, setSelected] = useState<string>();
  const { allyHeroes, enemyHeroes, counterMatrix } = analysis;
  const empty = allyHeroes.length === 0 || enemyHeroes.length === 0;

  const enemyMatchups = transposeMatchups(counterMatrix, index);
  const cells = swapped ? enemyMatchups : counterMatrix;
  // Scaled to the draft in front of you: a fixed bound washes out a set of tight matchups.
  const scale = autoScale(cells.flat().map((cell) => cell.edge));

  return (
    <Panel>
      <PanelHeader title="Counter matchups">
        {!loading && !empty && (
          <Segmented aria-label="Counter matchup view" size="sm" width="hug" value={view} onValueChange={setView}>
            <SegmentedItem value="chart">Chart</SegmentedItem>
            <SegmentedItem value="matrix">Matrix</SegmentedItem>
          </Segmented>
        )}
      </PanelHeader>
      {loading ? (
        <PanelBody>
          <SkeletonRows rows={6} />
        </PanelBody>
      ) : empty ? (
        <EmptyState variant="inline" className="px-4 py-6" title="Needs at least one hero on each side." />
      ) : view === "chart" ? (
        <CounterChart
          allyMatchups={counterMatrix}
          enemyMatchups={enemyMatchups}
          index={index}
          value={selected}
          onValueChange={setSelected}
        />
      ) : (
        // `@container` so the grid can derive its column width, and with it its square cap.
        <PanelBody className="@container flex flex-1 flex-col">
          <Stack gap={2} className="flex-1">
            <Stack gap={1} align="start">
              <Button
                variant="toggle"
                size="xs"
                aria-pressed={swapped}
                aria-label="Swap axes"
                onClick={() => setSwapped((current) => !current)}
              >
                <ArrowLeftRightIcon data-icon="inline-start" />
                Swap axes
              </Button>
              <Text as="p" variant="caption" tone="muted">
                Positive edges favor the row hero (left). Negative edges favor the column hero (top).
              </Text>
            </Stack>
            <MatchupGrid cells={cells} index={index} scale={scale} margins variant="matrix" />
          </Stack>
        </PanelBody>
      )}
    </Panel>
  );
}
