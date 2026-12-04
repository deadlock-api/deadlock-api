import { SeasonSky } from "~/components/patterns/page/SeasonScene";
import { useIdle } from "~/hooks/useIdle";
import { useSeasonalTheme, useSeasonMotion } from "~/hooks/useSeason";

/** A minute without input while a seasonal theme is on, and the idle scene plays until the next one. */
const IDLE_AFTER_MS = 60_000;

/** The root's `SeasonSky` in a seasonal theme: its idle scene while the visitor is idle, unless motion is switched off. */
export function LiveSeasonSky() {
  const theme = useSeasonalTheme();
  const [motion] = useSeasonMotion();
  const idle = useIdle(IDLE_AFTER_MS, theme !== null && motion);
  return <SeasonSky activity={idle ? "idle" : "active"} />;
}
