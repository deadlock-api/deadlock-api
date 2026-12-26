import { ChevronLeft, ChevronRight } from "lucide-react";

import { RevealActions } from "~/components/domain/minigames/RevealActions";
import { TerminalButton } from "~/components/domain/minigames/TerminalButton";
import { Input } from "~/components/ui/input";
import { Inline } from "~/components/ui/stack";
import { day } from "~/dayjs";
import { getTodayDate, isPlayableDate } from "~/lib/daily-seed";

/**
 * Moves a daily game between its days: the day before, a date field, the day after, and back to today from an archive
 * day. Only playable days are reported, from `epoch` up to today.
 */
export function DayNavigator({
  value,
  epoch,
  onValueChange,
  label = "Puzzle date",
  ...props
}: Omit<React.ComponentProps<typeof Inline>, "children"> & {
  /** The day shown, YYYY-MM-DD in UTC. */
  value: string;
  /** The game's first day. */
  epoch: string;
  onValueChange: (date: string) => void;
  /** Names the date field. */
  label?: string;
}) {
  const today = getTodayDate();
  const previous = day(value).subtract(1, "day").format("YYYY-MM-DD");
  const next = day(value).add(1, "day").format("YYYY-MM-DD");
  const goTo = (target: string) => {
    if (isPlayableDate(target, epoch)) onValueChange(target);
  };

  return (
    <Inline data-slot="day-navigator" justify="center" gap={2} {...props}>
      <TerminalButton
        size="icon-sm"
        onClick={() => goTo(previous)}
        disabled={!isPlayableDate(previous, epoch)}
        aria-label="Previous day"
        title="Previous day"
      >
        <ChevronLeft />
      </TerminalButton>

      <Input
        type="date"
        aria-label={label}
        value={value}
        min={epoch}
        max={today}
        onChange={(event) => goTo(event.target.value)}
        size="sm"
        className="cursor-target w-auto font-mono text-xs [color-scheme:dark] md:text-xs"
      />

      <TerminalButton
        size="icon-sm"
        onClick={() => goTo(next)}
        disabled={!isPlayableDate(next, epoch)}
        aria-label="Next day"
        title="Next day"
      >
        <ChevronRight />
      </TerminalButton>

      {/* Laid out on today's game too, so the day buttons stay put when the archive's Today comes in. */}
      <RevealActions revealed={value !== today} focusOnReveal={false}>
        <TerminalButton size="sm" onClick={() => goTo(today)}>
          Today
        </TerminalButton>
      </RevealActions>
    </Inline>
  );
}
