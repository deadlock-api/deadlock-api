import { useRouteContext } from "@tanstack/react-router";
import { useEffect, useSyncExternalStore } from "react";

import { savePreferences } from "~/lib/preferences";
import { SEASON_MOTION_ATTRIBUTE, SEASONAL_THEMES, type SeasonalTheme } from "~/lib/season";

const subscribe = () => () => {};

/**
 * The seasonal theme that is on: the one whose class the head script set on <html> from the visitor's date. Null while
 * server rendering and hydrating, so the markup matches; the theme's look comes from CSS and needs no render.
 */
export function useSeasonalTheme(): SeasonalTheme | null {
  return useSyncExternalStore(
    subscribe,
    () => SEASONAL_THEMES.find((theme) => document.documentElement.classList.contains(theme.className)) ?? null,
    () => null,
  );
}

/** The browser's own chrome in the season: the tab shows the dressed logo and the toolbar takes the theme's color. */
export function useSeasonBrowserChrome(theme: SeasonalTheme | null): void {
  useEffect(() => {
    if (!theme) return;
    const icon = document.createElement("link");
    icon.rel = "icon";
    icon.type = "image/svg+xml";
    icon.href = theme.logo;
    document.head.append(icon);
    const meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
    const color = meta?.content;
    if (meta) meta.content = theme.themeColor;
    return () => {
      icon.remove();
      if (meta && color !== undefined) meta.content = color;
    };
  }, [theme]);
}

function subscribeMotion(onChange: () => void) {
  const observer = new MutationObserver(onChange);
  observer.observe(document.documentElement, { attributes: true, attributeFilter: [SEASON_MOTION_ATTRIBUTE] });
  return () => observer.disconnect();
}

/**
 * Whether the season's scene may move, and the setter of the sidebar's switch. The head script marks <html> from the
 * preferences cookie before the first paint, and the server renders from the same cookie, so the markup matches on
 * hydration; every switch and the scene follow the attribute.
 */
export function useSeasonMotion(): [on: boolean, setOn: (on: boolean) => void] {
  const saved = useRouteContext({ from: "__root__", select: (context) => context.preferences.seasonMotion !== false });
  const on = useSyncExternalStore(
    subscribeMotion,
    () => document.documentElement.getAttribute(SEASON_MOTION_ATTRIBUTE) !== "off",
    () => saved,
  );
  const setOn = (next: boolean) => {
    if (next) document.documentElement.removeAttribute(SEASON_MOTION_ATTRIBUTE);
    else document.documentElement.setAttribute(SEASON_MOTION_ATTRIBUTE, "off");
    savePreferences({ seasonMotion: next });
  };
  return [on, setOn];
}
