import { PREFERENCES_COOKIE } from "~/lib/preferences";

/**
 * Seasonal themes: holidays that dress the site for a few days (tokens.css swaps the surfaces, season.css draws the
 * scene). Not the ranked seasons of `lib/seasons.ts`.
 */

export type SeasonalThemeId = "christmas";

export interface SeasonalTheme {
  /** Names the theme in markup (data-season on the sidebar's seasonal logo) and keys its click puffs. */
  id: SeasonalThemeId;
  /** The class on <html> that swaps in the theme's tokens (tokens.css) and draws its scene (season.css). */
  className: `theme-${SeasonalThemeId}`;
  /**
   * Whether a moment is in the theme's window, by the visitor's own calendar day. Inlined as source into
   * seasonScript(): a function declaration that references nothing outside itself.
   */
  isOn: (date: Date) => boolean;
  /** The brand mark dressed for the season: the sidebar logo and the browser tab icon. */
  logo: `/season/${string}.svg`;
  /** <meta name="theme-color"> in the season. */
  themeColor: string;
}

/** December 20th through 26th, by the visitor's own calendar day. */
export function isChristmas(date: Date): boolean {
  const day = date.getDate();
  return date.getMonth() === 11 && day >= 20 && day <= 26;
}

export const CHRISTMAS: SeasonalTheme = {
  id: "christmas",
  className: "theme-christmas",
  isOn: isChristmas,
  logo: "/season/christmas-logo.svg",
  // ds-allow color-literal: a meta tag cannot read CSS variables; mirrors --holly-700
  themeColor: "#1d6b47",
};

/**
 * Every seasonal theme, in priority order. A returning Halloween is one more entry (plus its scopes in tokens.css and
 * season.css).
 */
export const SEASONAL_THEMES: readonly SeasonalTheme[] = [CHRISTMAS];

/** On <html> while the visitor has turned the season's motion off ("off"); season.css stills the scene. */
export const SEASON_MOTION_ATTRIBUTE = "data-season-motion";

/**
 * The head script: adds the class of the first theme whose window holds the visitor's date (on the dev server, the
 * first theme), and marks the motion off when the preferences cookie says so (`seasonMotion: false`), both before the
 * body paints. `always` is a parameter so the unit test can run it without Vite.
 */
export function seasonScript(always: boolean = import.meta.env.DEV): string {
  const entries = SEASONAL_THEMES.map((t) => `[${JSON.stringify(t.className)},${t.isOn.toString()}]`).join(",");
  const cookie = JSON.stringify(`${PREFERENCES_COOKIE}=`);
  return (
    `(function(){var h=document.documentElement,d=new Date(),s=[${entries}];` +
    `for(var i=0;i<s.length;i++)if(${String(always)}||s[i][1](d)){h.classList.add(s[i][0]);break}` +
    `try{var c=document.cookie.split(";");for(var j=0;j<c.length;j++){var p=c[j].trim();` +
    `if(p.indexOf(${cookie})===0&&JSON.parse(decodeURIComponent(p.slice(${cookie}.length))).seasonMotion===false)` +
    `h.setAttribute(${JSON.stringify(SEASON_MOTION_ATTRIBUTE)},"off")}}catch(e){}})()`
  );
}
