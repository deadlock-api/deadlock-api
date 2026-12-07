import { MinusIcon, PlusIcon } from "lucide-react";
import { useState } from "react";

import { FilterCell, type FilterCellPassthroughProps } from "~/components/patterns/filter-bar/FilterCell";
import { Button } from "~/components/ui/button";
import { OptionRow } from "~/components/ui/option-row";
import { cn } from "~/lib/utils";

interface NumberSelectorBareProps extends Omit<React.ComponentProps<"div">, "onChange" | "children"> {
  value: number;
  onValueChange?: (value: number) => void;
  step?: number;
  min?: number;
  max?: number;
  /** The value as it reads: "30%" for 30. */
  format?: (value: number) => string;
  disabled?: boolean;
  /** Names the typed field for assistive technology. */
  label?: string;
}

/** The whole number typed into the field, kept within bounds; null for nothing to read ("", "abc"). */
function parseTyped(text: string, min: number, max: number): number | null {
  const digits = text.replace(/[^\d]/g, "");
  if (digits === "") return null;
  return Math.min(max, Math.max(min, Number(digits)));
}

/**
 * A stepper: the value between a minus and a plus button. The value is a field too: a tap or click selects it for typing
 * any number, which applies on Enter or when the field loses focus.
 */
function NumberSelectorBare({
  value,
  onValueChange,
  step = 1,
  min = 0,
  max = Number.POSITIVE_INFINITY,
  format = String,
  disabled = false,
  label = "Value",
  className,
  ...props
}: NumberSelectorBareProps) {
  // What is being typed, while the field has focus; otherwise the field shows the formatted value.
  const [draft, setDraft] = useState<string | null>(null);
  // Applies what was typed; the value now in force, which is the old one when nothing readable was typed.
  const apply = (text: string) => {
    const next = parseTyped(text, min, max);
    if (next !== null && next !== value) onValueChange?.(next);
    return next ?? value;
  };
  return (
    <div
      data-slot="number-selector"
      data-disabled={disabled || undefined}
      className={cn(
        // The ring for keyboard focus only: opening the popover focuses a button, which drew the frame red at once.
        "flex h-8 w-full min-w-0 items-center rounded-md border border-control-border bg-transparent p-0.5 text-sm has-focus-visible:border-ring has-focus-visible:ring-2 has-focus-visible:ring-ring",
        className,
      )}
      {...props}
    >
      <Button
        variant="ghost"
        size="icon-xs"
        aria-label="Decrease"
        className="text-muted-foreground"
        disabled={disabled || value <= min}
        onClick={() => onValueChange?.(Math.max(min, value - step))}
      >
        <MinusIcon />
      </Button>
      <input
        type="text"
        inputMode="numeric"
        enterKeyHint="done"
        autoComplete="off"
        aria-label={label}
        disabled={disabled}
        value={draft ?? format(value)}
        // The bare number while typing: "30", not "30%".
        onFocus={(event) => {
          setDraft(String(value));
          const field = event.currentTarget;
          // After React writes the bare number, so the whole of it is selected and the first key replaces it.
          requestAnimationFrame(() => field.select());
        }}
        onChange={(event) => setDraft(event.currentTarget.value)}
        onBlur={(event) => {
          apply(event.currentTarget.value);
          setDraft(null);
        }}
        onKeyDown={(event) => {
          if (event.key !== "Enter") return;
          event.preventDefault();
          // Applied, and the field shows it (clamped, or the old value back) for further typing.
          setDraft(String(apply(event.currentTarget.value)));
        }}
        // iOS zooms the page into a focused field under 16px; a coarse pointer gets 16px. The frame around the stepper
        // draws the focus ring (`has-focus-visible`), so the field itself draws none.
        className="w-0 min-w-8 flex-1 bg-transparent text-center font-medium tabular-nums focus-visible:outline-none pointer-coarse:text-base"
      />
      <Button
        variant="ghost"
        size="icon-xs"
        aria-label="Increase"
        className="text-muted-foreground"
        disabled={disabled || value >= max}
        onClick={() => onValueChange?.(Math.min(max, value + step))}
      >
        <PlusIcon />
      </Button>
    </div>
  );
}

interface NumberSelectorProps extends Omit<FilterCellPassthroughProps, "onChange"> {
  value: number;
  onValueChange?: (value: number) => void;
  label: string;
  step?: number;
  min?: number;
  /** The value the reset returns to; `min` without it. */
  defaultValue?: number;
}

interface ThresholdMenuProps extends Omit<React.ComponentProps<"div">, "onChange" | "children"> {
  value: number;
  onValueChange?: (value: number) => void;
  /** Names the presets for assistive technology: "Min matches presets". */
  label: string;
  /** The round thresholds offered as rows; `min` reads "Any". */
  presets: readonly number[];
  step?: number;
  min?: number;
  max?: number;
  /** A threshold as it reads: "30%" for 30. */
  format?: (value: number) => string;
}

/**
 * An "at least n" choice: round presets as a menu of option rows, then a stepper for any other number. The body of
 * `NumberSelector`'s popover, and of a `ColumnFilter` that keeps rows above a threshold.
 */
export function ThresholdMenu({
  value,
  onValueChange,
  label,
  presets,
  step = 1,
  min = 0,
  max,
  format = String,
  className,
  ...props
}: ThresholdMenuProps) {
  return (
    <div data-slot="threshold-menu" className={cn("flex flex-col gap-1", className)} {...props}>
      <fieldset aria-label={`${label} presets`} className="flex min-w-0 flex-col">
        {presets.map((preset) => (
          <OptionRow
            key={preset}
            selected={value === preset}
            aria-pressed={value === preset}
            onClick={() => onValueChange?.(preset)}
          >
            {preset === min ? "Any" : `≥ ${format(preset)}`}
          </OptionRow>
        ))}
      </fieldset>
      <div className="flex items-center gap-3 border-t ps-2 pt-2">
        <span className="shrink-0 type-caption text-muted-foreground">Custom</span>
        <NumberSelectorBare
          value={value}
          onValueChange={onValueChange}
          step={step}
          min={min}
          max={max}
          format={format}
          label={label}
        />
      </div>
    </div>
  );
}

/** An "at least n" filter: round presets as a menu, and a stepper for any other number. */
export function NumberSelector({
  value,
  onValueChange,
  label,
  step = 1,
  min = 0,
  defaultValue,
  contentClassName,
  ...props
}: NumberSelectorProps) {
  const resetValue = defaultValue ?? min;
  const presets = [...new Set([min, step, step * 5, step * 10, step * 50])].filter((v) => v >= min);

  return (
    <FilterCell
      label={label}
      value={value > min ? `≥ ${value}` : "Any"}
      active={value !== resetValue}
      onReset={() => onValueChange?.(resetValue)}
      contentClassName={cn("w-auto min-w-56 p-1 pb-2", contentClassName)}
      {...props}
    >
      <ThresholdMenu
        value={value}
        onValueChange={onValueChange}
        label={label}
        presets={presets}
        step={step}
        min={min}
      />
    </FilterCell>
  );
}
