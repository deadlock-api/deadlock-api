import { text } from "node:stream/consumers";

import { expect, test } from "@playwright/test";

import { upgrades } from "./fixtures";

// The default hero: the fixtures' hero list does not make every id a known hero, and an unknown one falls back to it.
const HERO_ID = 2;
/** Three builds, most played first; the second lists item 100, the others item 101. */
const BUILDS = [
  { id: 501, name: "Alpha Build", matches: 300, wins: 160, items: [101] },
  { id: 502, name: "Bravo Build", matches: 200, wins: 90, items: [100, 101] },
  { id: 503, name: "Charlie Build", matches: 100, wins: 55, items: [101] },
];
const HISTORY = [
  { date: "2026-12-06", wins: 3, losses: 2, matches: 5, players: 2 },
  { date: "2026-11-29", wins: 30, losses: 20, matches: 50, players: 18 },
  { date: "2026-11-22", wins: 13, losses: 12, matches: 25, players: 12 },
];
const unix = (date: string) => Date.parse(date) / 1000;

test.beforeEach(async ({ context }) => {
  await context.route("**/*", (route) => {
    const url = new URL(route.request().url());
    if (url.pathname === "/v1/analytics/hero-build-stats" && url.searchParams.get("hero_ids") === String(HERO_ID)) {
      if (url.searchParams.get("bucket")?.startsWith("start_time_")) {
        const buildId = url.searchParams.get("hero_build_id");
        const ids = buildId ? [Number(buildId)] : [501, 502];
        const minMatches = Number(url.searchParams.get("min_matches"));
        return route.fulfill({
          json: ids.flatMap((id) =>
            HISTORY.filter((row) => row.matches >= minMatches).map(({ date, ...row }) => ({
              ...row,
              hero_id: HERO_ID,
              hero_build_id: id,
              bucket: unix(date),
            })),
          ),
        });
      }
      return route.fulfill({
        json: (url.searchParams.has("bucket") ? [] : BUILDS).map((build) => ({
          hero_id: HERO_ID,
          hero_build_id: build.id,
          bucket: 0,
          wins: build.wins,
          losses: build.matches - build.wins,
          matches: build.matches,
          players: build.matches,
        })),
      });
    }
    if (url.pathname === "/v1/graphql" && route.request().postData()?.includes("hero_builds")) {
      // The page asks for every build under an alias `b<id>`.
      const ids = [...(route.request().postData() ?? "").matchAll(/b(\d+):/g)].map((match) => Number(match[1]));
      const data = Object.fromEntries(
        ids.map((id) => {
          const build = BUILDS.find((candidate) => candidate.id === id)!;
          return [
            `b${id}`,
            [
              {
                hero_build: {
                  hero_build_id: id,
                  name: build.name,
                  author_account_id: 1000 + id,
                  version: 1,
                  last_updated_timestamp: 1_790_000_000,
                  publish_timestamp: id === 502 ? unix("2026-10-12") : null,
                  language: 0,
                  details: {
                    mod_categories: [
                      {
                        name: "Core",
                        description: null,
                        mods: build.items.map((itemId) => ({ ability_id: itemId, annotation: null })),
                      },
                    ],
                    ability_order: null,
                  },
                },
              },
            ],
          ];
        }),
      );
      return route.fulfill({ json: { data } });
    }
    // Everything else the page reads about a build answers empty: the list is under test, not its details.
    if (url.pathname.startsWith("/v1/analytics/")) return route.fulfill({ json: [] });
    return url.hostname === "127.0.0.1" || url.hostname === "localhost" ? route.continue() : route.abort();
  });
});

test("the arrow keys step through the build list after a click on any cell", async ({ page }) => {
  await page.goto(`/analytics/builds?hero=${HERO_ID}&date_range=_`);
  const rows = page.getByRole("table", { name: "Builds, overview columns" }).locator("tbody > tr");
  await expect(rows).toHaveCount(3);
  await expect(rows.first()).toContainText("Alpha Build");

  // A click on a number cell, not the name button.
  await rows.nth(1).locator("td").nth(2).click();
  await expect(page).toHaveURL(/build=502/);
  await page.keyboard.press("ArrowDown");
  await expect(page).toHaveURL(/build=503/);
  await expect(rows.nth(2).getByRole("button", { name: "Charlie Build", exact: true })).toBeFocused();
  await page.keyboard.press("Home");
  await expect(page).toHaveURL(/build=501/);
  await expect(rows.first()).toHaveAttribute("data-state", "active");
});

test("the inline trend opens that build’s daily and weekly history and CSV export", async ({ page }) => {
  await page.clock.setFixedTime(new Date("2026-12-09T12:00:00Z"));
  const weeklyBatch = page.waitForRequest((request) => {
    const params = new URL(request.url()).searchParams;
    return params.get("bucket") === "start_time_week" && !params.has("hero_build_id");
  });
  await page.goto(`/analytics/builds?hero=${HERO_ID}&build=501&date_range=_&min_duration_s=1200`);
  const batch = new URL((await weeklyBatch).url()).searchParams;
  expect(batch.get("hero_ids")).toBe(String(HERO_ID));
  expect(batch.get("min_matches")).toBe("10");
  expect(batch.get("min_duration_s")).toBe("1200");
  expect(batch.get("min_unix_timestamp")).toBe(String(unix("2026-11-10")));

  const table = page.getByRole("table", { name: "Builds, overview columns" });
  const trigger = table.getByRole("button", { name: "Win rate history for Bravo Build" });
  await expect(trigger.locator("svg circle")).toHaveCount(2);
  await expect(
    table.getByRole("button", { name: "Win rate history for Alpha Build" }).locator("svg circle"),
  ).toHaveCount(2);
  await expect(table.getByRole("button", { name: "Win rate history for Charlie Build" })).toBeVisible();
  const weeklyRequest = page.waitForRequest((request) => {
    const params = new URL(request.url()).searchParams;
    return params.get("bucket") === "start_time_week" && params.has("hero_build_id");
  });
  await trigger.click();
  await expect(page).toHaveURL(/build=501/);
  const weekly = new URL((await weeklyRequest).url()).searchParams;
  expect(weekly.get("hero_build_id")).toBe("502");
  expect(weekly.get("hero_ids")).toBe(String(HERO_ID));
  expect(weekly.get("min_matches")).toBe("1");
  expect(weekly.get("min_duration_s")).toBe("1200");
  expect(weekly.get("min_unix_timestamp")).toBe(String(unix("2026-11-10")));

  const dialog = page.getByRole("dialog", { name: "Bravo Build · Stats over time" });
  await expect(dialog.getByText("80 matches")).toBeVisible();
  await page.mouse.move(0, 0);
  const weeklyChart = dialog.getByRole("application", { name: "Win rate by week" });
  await weeklyChart.focus();
  await expect(dialog.getByText("Week of Nov 8, 2026")).toBeVisible();
  for (let index = 0; index < 4; index += 1) {
    await page.keyboard.press("ArrowRight");
  }
  await expect(dialog.getByText("Week of Dec 6, 2026")).toBeVisible();

  const dailyRequest = page.waitForRequest(
    (request) => new URL(request.url()).searchParams.get("bucket") === "start_time_day",
  );
  await dialog.getByText("Daily", { exact: true }).click();
  await dailyRequest;
  await expect(dialog.getByRole("figure", { name: "Win rate by day" })).toBeVisible();

  const publishedRequest = page.waitForRequest(
    (request) => new URL(request.url()).searchParams.get("min_unix_timestamp") === String(unix("2026-10-12")),
  );
  await dialog.getByText("Since published", { exact: true }).click();
  await publishedRequest;
  const downloadPromise = page.waitForEvent("download");
  await dialog.getByRole("button", { name: "Save data (CSV)" }).click();
  const download = await downloadPromise;
  expect(download.suggestedFilename()).toBe("build-502-daily.csv");
  const csv = await text(await download.createReadStream());
  expect(csv).toContain("2026-11-29,50,30,20,18,0.6,");
  expect(csv).toContain("2026-12-06,5,3,2,2,,,");
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(trigger).toBeFocused();

  await page.setViewportSize({ width: 390, height: 844 });
  const fallback = table.getByRole("button", { name: "Win rate history for Charlie Build" });
  await expect(fallback).toBeVisible();
  await fallback.press("Enter");
  await expect(page.getByRole("dialog", { name: "Charlie Build · Stats over time" })).toBeVisible();
});

test("the item filter keeps the builds that list the item", async ({ page }) => {
  await page.goto(`/analytics/builds?hero=${HERO_ID}&date_range=_&with_items=${upgrades[0].id}`);
  const rows = page.getByRole("table", { name: "Builds, overview columns" }).locator("tbody > tr");
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText("Bravo Build");

  await page.goto(`/analytics/builds?hero=${HERO_ID}&date_range=_&without_items=${upgrades[0].id}`);
  await expect(rows).toHaveCount(2);
  await expect(rows.first()).toContainText("Alpha Build");
});

test("the page title names the hero in the URL and follows the hero filter", async ({ page }) => {
  await page.goto("/analytics/builds?date_range=_");
  await expect(page).toHaveTitle("Deadlock Build Stats: Best Hero Builds by Win Rate");

  await page.goto("/analytics/builds?hero=11&date_range=_");
  await expect(page).toHaveTitle("Dynamo Build Stats | Deadlock API");

  const infernus = page.getByRole("gridcell").getByRole("button", { name: "Infernus" });
  // A click before hydration does nothing, so it repeats until the picker opens.
  await expect(async () => {
    await page.getByRole("button", { name: /^Hero\b.*Dynamo/ }).click();
    await expect(infernus).toBeVisible({ timeout: 1000 });
  }).toPass();
  await infernus.click();
  await expect(page).toHaveURL(/hero=1&/);
  await expect(page).toHaveTitle("Infernus Build Stats | Deadlock API");
});
