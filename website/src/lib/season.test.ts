import assert from "node:assert/strict";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

import { isChristmas, SEASON_MOTION_ATTRIBUTE, SEASONAL_THEMES, seasonScript } from "./season";

// Local dates: the season follows the visitor's own calendar day.
test("Christmas runs from December 20th through 26th", () => {
  assert.equal(isChristmas(new Date(2026, 11, 19, 23, 59, 59)), false);
  assert.equal(isChristmas(new Date(2026, 11, 20, 0, 0, 0)), true);
  assert.equal(isChristmas(new Date(2026, 11, 24, 12, 0)), true);
  assert.equal(isChristmas(new Date(2026, 11, 26, 23, 59, 59)), true);
  assert.equal(isChristmas(new Date(2026, 11, 27, 0, 0, 0)), false);
});

test("no Christmas the rest of the year", () => {
  assert.equal(isChristmas(new Date(2026, 5, 15)), false);
  assert.equal(isChristmas(new Date(2026, 9, 31)), false);
  assert.equal(isChristmas(new Date(2027, 0, 1)), false);
});

// A fresh context has no module scope: the source works there only if it references nothing outside itself.
test("the predicate is self-contained, so the head script can inline its source", () => {
  const inlined = runInNewContext(`(${isChristmas.toString()})`) as (date: Date) => boolean;
  assert.equal(inlined(new Date(2026, 11, 24)), true);
  assert.equal(inlined(new Date(2026, 11, 27)), false);
});

/**
 * Runs the head script in a fresh context with a stub document on a fixed local day and with `cookie`; returns the
 * classes it added.
 */
function runScript(
  source: string,
  year: number,
  month: number,
  day: number,
  cookie = "",
  attributes = new Map<string, string>(),
): string[] {
  const added: string[] = [];
  const stub = {
    cookie,
    documentElement: {
      classList: { add: (name: string) => void added.push(name) },
      setAttribute: (name: string, value: string) => void attributes.set(name, value),
    },
  };
  class FixedDate extends Date {
    constructor() {
      super(year, month, day, 12);
    }
  }
  runInNewContext(source, { document: stub, Date: FixedDate });
  return added;
}

test("the head script adds the class only in the season, and always when told to", () => {
  assert.deepEqual(runScript(seasonScript(false), 2026, 11, 24), ["theme-christmas"]);
  assert.deepEqual(runScript(seasonScript(false), 2026, 11, 27), []);
  assert.deepEqual(runScript(seasonScript(true), 2026, 5, 15), ["theme-christmas"]);
});

test("the head script marks the motion off only when the preferences cookie says so", () => {
  const motion = (cookie: string) => {
    const attributes = new Map<string, string>();
    runScript(seasonScript(false), 2026, 11, 24, cookie, attributes);
    return attributes.get(SEASON_MOTION_ATTRIBUTE);
  };
  const off = encodeURIComponent(JSON.stringify({ dateFilter: "patch", seasonMotion: false }));
  assert.equal(motion(`a=1; preferences=${off}; b=2`), "off");
  assert.equal(motion(`preferences=${encodeURIComponent(JSON.stringify({ seasonMotion: true }))}`), undefined);
  assert.equal(motion(""), undefined);
  assert.equal(motion("preferences=%7Bnot json"), undefined);
  assert.equal(motion(`xpreferences=${off}`), undefined);
});

test("every seasonal theme is well formed", () => {
  for (const theme of SEASONAL_THEMES) {
    assert.equal(theme.className, `theme-${theme.id}`);
    assert.ok(theme.logo.startsWith("/season/"));
    assert.match(theme.themeColor, /^#[0-9a-f]{6}$/);
  }
});
