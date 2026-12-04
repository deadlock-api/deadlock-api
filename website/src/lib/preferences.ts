export const PREFERENCES_COOKIE = "preferences";

const DATE_FILTERS = ["season", "patch"] as const;

type Json = string | number | boolean | null | Json[] | { [key: string]: Json };

// Fields are optional; unknown fields survive updates from older clients. It rides in the router context, so it
// stays JSON.
export interface Preferences {
  dateFilter?: (typeof DATE_FILTERS)[number];
  /** False once the visitor turned a seasonal theme's motion off (the sidebar's "Snow and lights" switch). */
  seasonMotion?: boolean;
  [field: string]: Json | undefined;
}

/**
 * The cookie's JSON as preferences: a field with an unknown value is dropped, other fields pass through. Checked by
 * hand because this runs in the entry chunk of every page, where a schema library would cost more than the page shell.
 */
function toPreferences(value: unknown): Preferences {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return {};
  const { dateFilter, seasonMotion, ...rest } = value as Record<string, Json>;
  const preferences: Preferences = rest;
  if (DATE_FILTERS.some((known) => known === dateFilter))
    preferences.dateFilter = dateFilter as Preferences["dateFilter"];
  if (typeof seasonMotion === "boolean") preferences.seasonMotion = seasonMotion;
  return preferences;
}

export function parsePreferencesCookie(cookies = ""): Preferences {
  const cookie = cookies
    .split(";")
    .map((part) => part.trim())
    .find((part) => part.startsWith(`${PREFERENCES_COOKIE}=`));
  if (!cookie) return {};
  try {
    const value = decodeURIComponent(cookie.slice(PREFERENCES_COOKIE.length + 1));
    return toPreferences(JSON.parse(value));
  } catch {
    return {};
  }
}

export function savePreferences(updates: Partial<Preferences>) {
  const preferences = toPreferences({ ...parsePreferencesCookie(document.cookie), ...updates });
  const value = encodeURIComponent(JSON.stringify(preferences));
  const secure = location.protocol === "https:" ? "; Secure" : "";
  document.cookie = `${PREFERENCES_COOKIE}=${value}; Path=/; Max-Age=31536000; SameSite=Lax${secure}`;
}
