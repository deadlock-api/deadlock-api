import { day } from "~/dayjs";

export const BUILD_HISTORY_MIN_MATCHES = 10;
// The API's demo-derived stats start on March 1, 2026.
export const FIRST_BUILD_STATS_TIMESTAMP = 1_772_323_200;
const DAY_S = 86_400;

export function last30DaysStart(today: number) {
  return today - 29 * DAY_S;
}

export function buildHistoryBuckets(start: number, end: number, interval: "daily" | "weekly"): number[] {
  const firstDay = day.unix(start).utc().startOf("day");
  // The API's weekly buckets start on Sunday in UTC.
  const firstBucket = interval === "weekly" ? firstDay.subtract(firstDay.day(), "day") : firstDay;
  const step = interval === "weekly" ? 7 * DAY_S : DAY_S;
  const buckets: number[] = [];
  for (let bucket = firstBucket.unix(); bucket <= end; bucket += step) buckets.push(bucket);
  return buckets;
}
