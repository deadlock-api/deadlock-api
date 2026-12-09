import { useQuery } from "@tanstack/react-query";
import type { ComponentProps } from "react";

import { HeroImage } from "~/components/domain/assets/HeroImage";
import { PanelBody } from "~/components/patterns/panel/Panel";
import { Button } from "~/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "~/components/ui/card";
import { Grid } from "~/components/ui/grid";
import { useNextHeadingLevel } from "~/components/ui/heading";
import { ProgressBar } from "~/components/ui/progress-bar";
import { Inline, Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import type { MatchupCell, StatsIndex } from "~/lib/team-builder/analysis";
import { autoScale, compactNumber, formatCount, formatPoints } from "~/lib/team-builder/format";
import { TONE_COLOR, toneOf } from "~/lib/tone";
import { heroesQueryOptions } from "~/queries/asset-queries";

import { MatchupTooltip } from "./StatTooltip";

interface CounterChartProps extends Omit<ComponentProps<typeof PanelBody>, "children"> {
  matchups: MatchupCell[][];
  index: StatsIndex;
}

function CounterBars({ matchups, index }: CounterChartProps) {
  const headingLevel = useNextHeadingLevel();
  const { data: names } = useQuery({
    ...heroesQueryOptions,
    select: (heroes) => new Map(heroes.map((hero) => [hero.id, hero.name])),
  });
  const nameOf = (heroId: number) => names?.get(heroId) ?? `Hero ${heroId}`;
  const scale = autoScale(matchups.flatMap((row) => row.map((cell) => cell.edge)));

  return (
    <Grid columns={{ base: 1, lg: 2, xl: 3 }}>
      {matchups.map((row) => {
        const heroId = row[0].hero;
        const hero = nameOf(heroId);
        return (
          <Card key={heroId} size="xs" tone="inset" data-slot="counter-hero">
            <CardHeader>
              <CardTitle as={headingLevel}>
                <Inline asChild gap={1.5} wrap="nowrap">
                  <span>
                    <HeroImage heroId={heroId} decorative shape="circle" className="size-7 shrink-0" />
                    {hero}
                  </span>
                </Inline>
              </CardTitle>
            </CardHeader>
            <CardContent>
              <Stack asChild gap={1.5}>
                <ul aria-label={`Opponents for ${hero}`}>
                  {row.map((cell) => {
                    const edge = Number(formatPoints(cell.edge));
                    const magnitude = Number.isFinite(edge) ? Math.abs(edge) : undefined;
                    const tone = toneOf(edge);
                    const opponent = nameOf(cell.enemy);
                    const favored = edge > 0 ? hero : opponent;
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
                              aria-label={`Against ${opponent}. ${outcome}. ${formatCount(cell.matches)} matches.`}
                            >
                              <Inline asChild gap={1.5} wrap="nowrap">
                                <span>
                                  <HeroImage
                                    heroId={cell.enemy}
                                    decorative
                                    shape="circle"
                                    className="size-6 shrink-0"
                                  />
                                  <Stack asChild gap={0}>
                                    <span>
                                      <Text variant="label">{opponent}</Text>
                                      <Text variant="caption" tone="muted" numeric="tabular">
                                        {compactNumber(cell.matches)} matches
                                      </Text>
                                    </span>
                                  </Stack>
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
            </CardContent>
          </Card>
        );
      })}
    </Grid>
  );
}

export function CounterChart({ matchups, index, ...props }: CounterChartProps) {
  return (
    <PanelBody data-slot="counter-chart" {...props}>
      <CounterBars matchups={matchups} index={index} />
    </PanelBody>
  );
}
