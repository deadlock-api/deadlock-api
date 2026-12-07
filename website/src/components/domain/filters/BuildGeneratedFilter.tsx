import { StringOption, StringSelector } from "~/components/patterns/filter-bar/StringSelector";
import type { GeneratedBuildsFilter } from "~/lib/build-stats";

/**
 * Builds a tool generated from match stats (the AI badge: a generator site's builds, or notes filled into a stat
 * template): hidden, the only ones shown, or null for either.
 */
export function BuildGeneratedFilter({
  value,
  defaultValue = null,
  onValueChange,
  label = "AI builds",
  ...props
}: Omit<React.ComponentProps<typeof StringSelector>, "value" | "defaultValue" | "onValueChange" | "children"> & {
  value?: GeneratedBuildsFilter | null;
  defaultValue?: GeneratedBuildsFilter | null;
  onValueChange?: (next: GeneratedBuildsFilter | null) => void;
}) {
  return (
    <StringSelector
      label={label}
      value={value === undefined ? undefined : (value ?? "")}
      defaultValue={defaultValue ?? ""}
      onValueChange={(next) => onValueChange?.(next === "hide" || next === "only" ? next : null)}
      {...props}
    >
      <StringOption value="">Any</StringOption>
      <StringOption value="hide">Hide</StringOption>
      <StringOption value="only">Only</StringOption>
    </StringSelector>
  );
}
