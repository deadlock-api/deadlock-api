import { cn } from "~/lib/utils";

/**
 * The seasonal sky behind the page: a band of faint stars at the top and three depths of snow falling past (far and
 * near specks, a few large crystals). `activity="idle"` (while the visitor is idle) adds a moon rising in the end
 * corner and Santa's sleigh crossing it on a trail of stardust. Render it before the `AppFrame`. The frame is flat and
 * transparent, so the sky shows behind everything that is not on a card or panel, text included; every layer is kept
 * dim enough (relative luminance 0.040 or under) that muted text on it keeps 4.5:1. It draws nothing until a seasonal
 * theme (`.theme-christmas`) turns on `--season-display` and names its colors and images (tokens.css, season.css),
 * and nothing under forced colors.
 */
export function SeasonSky({
  activity = "active",
  className,
  ...props
}: Omit<React.ComponentProps<"div">, "children"> & { activity?: "active" | "idle" }) {
  return (
    <div
      data-slot="season-sky"
      data-activity={activity}
      aria-hidden="true"
      className={cn("pointer-events-none fixed inset-0 overflow-hidden select-none", className)}
      {...props}
    >
      <div data-slot="season-sky-stars" />
      <div data-slot="season-sky-fall" />
      <div data-slot="season-sky-fall" />
      <div data-slot="season-sky-fall" />
      <div data-slot="season-sky-moon" />
      <div data-slot="season-sky-crosser" />
    </div>
  );
}

/**
 * A string of lights along the top gutter of the `AppFrame`, below md under the app bar. Render it as the frame's first
 * child: it is absolute, takes no space and scrolls away with the page. Like `SeasonSky` it draws nothing outside a
 * seasonal theme.
 */
export function SeasonGarland({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="season-garland"
      aria-hidden="true"
      className={cn(
        "pointer-events-none absolute inset-x-0 top-0 h-4 overflow-hidden select-none max-md:top-app-bar",
        className,
      )}
      {...props}
    >
      <div data-slot="season-garland-wire" />
      <div data-slot="season-garland-bulbs" />
      <div data-slot="season-garland-bulbs" />
    </div>
  );
}

/**
 * What moves in front of the page without taking input, and only briefly, so nothing stays over the data: now and then
 * a gust of snow. Its children are the `SeasonPuff`s of clicks. It stays under the app bar and overlays (z-30) and
 * every input (`pointer-events-none`). Render it after the `AppFrame`. It draws nothing outside a seasonal theme, and
 * nothing at all under `prefers-reduced-motion`, forced colors or the "Snow and lights" switch turned off.
 */
export function SeasonFlock({ className, children, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="season-flock"
      aria-hidden="true"
      className={cn("pointer-events-none fixed inset-0 z-30 overflow-hidden select-none", className)}
      {...props}
    >
      <div data-slot="season-flock-gust" />
      {children}
    </div>
  );
}

/**
 * What only a seasonal theme shows, such as the control that stills its motion: always in the markup, so in the
 * season it is there from the first paint (the head script sets the theme before it) and never pops in after
 * hydration; outside it, it is `display: none` and out of the accessibility tree. Lays out as a block.
 */
export function SeasonOnly({ className, ...props }: React.ComponentProps<"div">) {
  return <div data-slot="season-only" className={className} {...props} />;
}

export type SeasonPuffKind = "flake" | "star" | "gift" | "hoho";

/**
 * A little surprise where the visitor clicked, inside a `SeasonFlock`: a snowflake that drifts down, a star that
 * shoots up, a present that hops, or a "Ho ho ho!" that pops. `x` and `y` are viewport pixels; it plays once and
 * calls `onAnimationEnd`, so the owner can drop it.
 */
export function SeasonPuff({
  kind = "flake",
  x = 0,
  y = 0,
  style,
  ...props
}: Omit<React.ComponentProps<"div">, "children"> & { kind?: SeasonPuffKind; x?: number; y?: number }) {
  return (
    <div
      data-slot="season-puff"
      data-kind={kind}
      style={{ "--puff-x": `${x}px`, "--puff-y": `${y}px`, ...style } as React.CSSProperties}
      {...props}
    >
      {kind === "hoho" ? "Ho ho ho!" : null}
    </div>
  );
}
