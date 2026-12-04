import { useEffect, useRef, useState } from "react";

import { SeasonFlock, SeasonPuff, type SeasonPuffKind } from "~/components/patterns/page/SeasonScene";
import { useSeasonalTheme, useSeasonBrowserChrome, useSeasonMotion } from "~/hooks/useSeason";
import type { SeasonalThemeId } from "~/lib/season";

/** At most this many surprises in the air, so a burst of clicks stays a handful. */
const MAX_PUFFS = 8;
/** What a click may release, per theme; a kind listed twice comes twice as often. */
const PUFFS = { christmas: ["flake", "flake", "star", "gift", "hoho"] } as const satisfies Record<
  SeasonalThemeId,
  readonly SeasonPuffKind[]
>;

interface Puff {
  id: number;
  kind: SeasonPuffKind;
  x: number;
  y: number;
}

/**
 * The root's `SeasonFlock` in a seasonal theme: a surprise at every click, unless motion is reduced or switched off.
 * It also dresses the browser tab for the season.
 */
export function LiveSeasonFlock() {
  const theme = useSeasonalTheme();
  useSeasonBrowserChrome(theme);
  const [motion] = useSeasonMotion();
  const [puffs, setPuffs] = useState<Puff[]>([]);
  // A ref, not `next++` on a captured variable, which the React Compiler cannot lower.
  const nextId = useRef(0);

  useEffect(() => {
    if (!theme || !motion) return;
    const kinds: readonly SeasonPuffKind[] = PUFFS[theme.id];
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)");
    const onPointerDown = (event: PointerEvent) => {
      if (event.button !== 0 || reduce.matches) return;
      nextId.current += 1;
      const kind = kinds[Math.floor(Math.random() * kinds.length)] ?? "flake";
      const puff = { id: nextId.current, kind, x: event.clientX, y: event.clientY };
      setPuffs((current) => [...current, puff].slice(-MAX_PUFFS));
    };
    window.addEventListener("pointerdown", onPointerDown, { passive: true });
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      // A hidden flock ends no animation, so puffs still in the air when motion stops would never be dropped.
      setPuffs([]);
    };
  }, [theme, motion]);

  return (
    <SeasonFlock>
      {puffs.map((puff) => (
        <SeasonPuff
          key={puff.id}
          kind={puff.kind}
          x={puff.x}
          y={puff.y}
          onAnimationEnd={(event) => {
            // Only the puff's own animation ends it, not one bubbling up from a child.
            if (event.target === event.currentTarget) {
              setPuffs((current) => current.filter((other) => other.id !== puff.id));
            }
          }}
        />
      ))}
    </SeasonFlock>
  );
}
