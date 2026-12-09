import { useQuery } from "@tanstack/react-query";
import type { ComponentProps } from "react";

import { HeroImage } from "~/components/domain/assets/HeroImage";
import { PanelBody } from "~/components/patterns/panel/Panel";
import { Button } from "~/components/ui/button";
import { Field } from "~/components/ui/field";
import { ProgressBar } from "~/components/ui/progress-bar";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "~/components/ui/select";
import { Inline, Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import type { MatchupCell, StatsIndex } from "~/lib/team-builder/analysis";
import { autoScale, formatPoints } from "~/lib/team-builder/format";
import { TEAM_NAMES } from "~/lib/team-builder/lanes";
import { TONE_COLOR, toneOf } from "~/lib/tone";
import { heroesQueryOptions } from "~/queries/asset-queries";

import { MatchupTooltip } from "./StatTooltip";

interface CounterChartProps extends Omit<ComponentProps<typeof PanelBody>, "children"> {
  allyMatchups: MatchupCell[][];
  enemyMatchups: MatchupCell[][];
  index: StatsIndex;
  value: string | undefined;
  onValueChange: (value: string) => void;
}

export function CounterChart({
  allyMatchups,
  enemyMatchups,
  index,
  value,
  onValueChange,
  ...props
}: CounterChartProps) {
  const { data: names } = useQuery({
    ...heroesQueryOptions,
    select: (heroes) => new Map(heroes.map((hero) => [hero.id, hero.name])),
  });
  const nameOf = (heroId: number) => names?.get(heroId) ?? `Hero ${heroId}`;
  const groups = (["ally", "enemy"] as const).map((side) => ({
    side,
    options: (side === "ally" ? allyMatchups : enemyMatchups).map((cells) => ({
      key: `${side}-${cells[0].hero}`,
      hero: cells[0].hero,
      cells,
    })),
  }));
  const options = groups.flatMap((group) => group.options);
  const selected = options.find((option) => option.key === value) ?? options[0];
  if (!selected) return null;

  // Hold the scale across hero selections so edges stay comparable throughout the draft.
  const scale = autoScale(options.flatMap((option) => option.cells.map((cell) => cell.edge)));

  return (
    <PanelBody data-slot="counter-chart" {...props}>
      <Stack gap={3}>
        <Field label="Matchups for" orientation="horizontal">
          <Select value={selected.key} onValueChange={onValueChange}>
            <SelectTrigger size="sm" className="flex-1">
              <SelectValue />
            </SelectTrigger>
            <SelectContent position="popper" align="start">
              {groups.map(({ side, options }) => (
                <SelectGroup key={side}>
                  <SelectLabel>{TEAM_NAMES[side]}</SelectLabel>
                  {options.map(({ key, hero }) => (
                    <SelectItem key={key} value={key}>
                      {nameOf(hero)}
                    </SelectItem>
                  ))}
                </SelectGroup>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Stack asChild gap={2}>
          <ul aria-label={`Opponents for ${nameOf(selected.hero)}`}>
            {selected.cells.map((cell) => {
              const edge = Number(formatPoints(cell.edge));
              const magnitude = Number.isFinite(edge) ? Math.abs(edge) : undefined;
              const tone = toneOf(edge);
              const opponent = nameOf(cell.enemy);
              const favored = edge > 0 ? nameOf(cell.hero) : opponent;
              const outcome =
                magnitude === undefined
                  ? "No data"
                  : magnitude === 0
                    ? "Even"
                    : `${favored} favored · ${magnitude.toFixed(1)} pts`;

              return (
                <Stack key={cell.enemy} asChild gap={0.5}>
                  <li>
                    <MatchupTooltip cell={cell} index={index}>
                      <Button
                        variant="row"
                        size="sm-tight"
                        className="min-h-8 justify-between gap-x-2"
                        aria-label={`Against ${opponent}. ${outcome}`}
                      >
                        <Inline asChild gap={1.5} wrap="nowrap">
                          <span>
                            <HeroImage heroId={cell.enemy} decorative shape="circle" className="size-6 shrink-0" />
                            <Text variant="label">{opponent}</Text>
                          </span>
                        </Inline>
                        <Text variant="caption" tone={tone} align="end" numeric="tabular">
                          {outcome}
                        </Text>
                      </Button>
                    </MatchupTooltip>
                    {magnitude !== undefined && (
                      <ProgressBar variant="thin" color={TONE_COLOR[tone]} value={magnitude} max={scale} />
                    )}
                  </li>
                </Stack>
              );
            })}
          </ul>
        </Stack>
      </Stack>
    </PanelBody>
  );
}
