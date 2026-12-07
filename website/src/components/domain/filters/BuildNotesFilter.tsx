import { StringOption, StringSelector } from "~/components/patterns/filter-bar/StringSelector";

/** The shares of a build's items, in percent, it can be asked to have notes on; 1 is "at least one note". */
const SHARES = [25, 50, 75] as const;

/**
 * How many of a build's items must carry a note a person wrote, in percent; null for any. Notes a tool generated from
 * match stats do not count.
 */
export function BuildNotesFilter({
  value,
  defaultValue = null,
  onValueChange,
  label = "Notes",
  ...props
}: Omit<React.ComponentProps<typeof StringSelector>, "value" | "defaultValue" | "onValueChange" | "children"> & {
  value?: number | null;
  defaultValue?: number | null;
  onValueChange?: (percent: number | null) => void;
}) {
  return (
    <StringSelector
      label={label}
      value={value === undefined ? undefined : value === null ? "" : String(value)}
      defaultValue={defaultValue === null ? "" : String(defaultValue)}
      onValueChange={(next) => onValueChange?.(next === "" ? null : Number(next))}
      {...props}
    >
      <StringOption value="">Any</StringOption>
      <StringOption value="1">Some</StringOption>
      {SHARES.map((percent) => (
        <StringOption key={percent} value={String(percent)}>
          {`≥ ${percent}% of items`}
        </StringOption>
      ))}
    </StringSelector>
  );
}
