import { HeroImage } from "~/components/domain/assets/HeroImage";
import { HeroName } from "~/components/domain/assets/HeroName";
import { Tooltip, TooltipHeader, TooltipStat, TooltipStats, TooltipTarget } from "~/components/ui/tooltip";
import type { MatchupCell, StatsIndex } from "~/lib/team-builder/analysis";
import { deltaClass, formatCount, formatPoints, formatRate } from "~/lib/team-builder/format";

export interface TooltipRow {
  label: string;
  value: string;
  className?: string;
}

/** The one hover surface every Team Builder number uses, so they all read the same way. */
export function StatTooltip({
  leading,
  title,
  rows,
  trigger = "hover",
  children,
}: {
  leading?: React.ReactNode;
  title: React.ReactNode;
  rows: TooltipRow[];
  /**
   * `toggle` for a trigger that only holds data (a portrait, a margin, a heat cell): a tap opens the card, so a touch
   * reader gets its numbers too. A trigger with its own action (a row that picks) stays `hover`.
   */
  trigger?: "hover" | "toggle";
  children: React.ReactNode;
}) {
  return (
    <Tooltip
      side="right"
      trigger={trigger}
      content={
        <>
          <TooltipHeader leading={leading} title={title} />
          <TooltipStats>
            {rows.map((row) => (
              <TooltipStat key={row.label} label={row.label} value={row.value} className={row.className} />
            ))}
          </TooltipStats>
        </>
      }
    >
      {children}
    </Tooltip>
  );
}

export function MatchupTooltip({
  cell,
  index,
  children,
}: {
  cell: MatchupCell;
  index: StatsIndex;
  children: React.ReactNode;
}) {
  return (
    <StatTooltip
      trigger="toggle"
      title={
        <span className="flex gap-1">
          <HeroName heroId={cell.hero} /> vs. <HeroName heroId={cell.enemy} />
        </span>
      }
      rows={[
        { label: "Win rate in this matchup", value: formatRate(cell.winRate) },
        { label: "Own baseline", value: formatRate(index.heroWinRate(cell.hero)) },
        { label: "Edge", value: formatPoints(cell.edge), className: deltaClass(cell.edge) },
        { label: "Matches", value: formatCount(cell.matches) },
      ]}
    >
      {children}
    </StatTooltip>
  );
}

/** Portrait hover: who this is and how the hero does on its own. */
export function HeroTooltip({
  heroId,
  index,
  children,
}: {
  heroId: number;
  index: StatsIndex;
  children: React.ReactNode;
}) {
  const sample = index.heroSample(heroId);
  return (
    <StatTooltip
      trigger="toggle"
      // A name element rather than a string: the card renders on hover, so a grid full of portraits
      // does not each hold a hero-asset subscription just to label a tooltip nobody opened.
      leading={<HeroImage heroId={heroId} shape="circle" className="size-5 shrink-0" />}
      title={<HeroName heroId={heroId} />}
      rows={[
        { label: "Baseline win rate", value: formatRate(index.heroWinRate(heroId)) },
        {
          label: "vs. even",
          value: formatPoints(index.soloEdge(heroId)),
          className: deltaClass(index.soloEdge(heroId)),
        },
        { label: "Matches", value: formatCount(sample?.matches ?? 0) },
      ]}
    >
      {/* A real element for Radix to hold: `AssetImage` forwards neither ref nor pointer handlers,
          so a portrait passed straight to the trigger drops them silently. Focusable, so the card opens from the
          keyboard too. */}
      <TooltipTarget>{children}</TooltipTarget>
    </StatTooltip>
  );
}
