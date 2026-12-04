import { SwitchField } from "~/components/ui/switch-field";
import { useSeasonMotion } from "~/hooks/useSeason";

/** Stops and starts a seasonal theme's moving snow, lights and idle scene (WCAG 2.2.2); the choice is remembered. */
export function SeasonMotionSwitch(props: Omit<React.ComponentProps<typeof SwitchField>, "label" | "checked">) {
  const [on, setOn] = useSeasonMotion();
  return <SwitchField label="Snow and lights" checked={on} onCheckedChange={setOn} {...props} />;
}
