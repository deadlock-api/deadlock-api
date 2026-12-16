import type { PlayerPerformanceCurvePoint } from "deadlock_api_client";

import { curveGroupSouls, SOUL_SOURCE_GROUPS, type SoulSourceGroup } from "~/components/domain/match/soul-sources";

/** Past 45 minutes only a hero's longest matches remain, so averages swing on small samples. */
export const HERO_SOUL_CURVE_LAST_MINUTE = 45;

/** Drop late tail snapshots backed by too few matches to trust as a benchmark. */
export const HERO_SOUL_CURVE_MIN_SAMPLES = 30;

/** Key match-time benchmarks matching the API's absolute-time snapshots (no interpolation). */
export const HERO_SOUL_CHECKPOINTS = [
  { minute: 9, label: "9 min · Lane" },
  { minute: 15, label: "15 min · Early mid" },
  { minute: 20, label: "20 min · Mid game" },
  { minute: 30, label: "30 min · Late game" },
] as const;

export interface HeroSoulPoint {
  /** Match clock in whole minutes (0, 3, 6, 9, 12, 15, 20, ...). */
  minute: number;
  /** Average total net worth (souls) at this minute. */
  avg: number;
  /** Standard deviation of net worth at this minute. */
  std: number;
  /** Lower end of the typical (±1σ) range, clamped at 0. */
  low: number;
  /** Upper end of the typical (±1σ) range. */
  high: number;
  /** Range tuple for the ±1σ shaded band in Recharts. */
  band: [number, number];
  /** All-heroes average net worth at this minute, when available. */
  baseline: number | null;
  /** Difference against the all-heroes average (`avg - baseline`). */
  diff: number | null;
  /** Relative difference against the all-heroes average (`avg / baseline - 1`). */
  diffRatio: number | null;
  /** Cumulative average souls per minute from match start (`avg / minute`), null at 0m. */
  soulsPerMin: number | null;
  /** Average souls per minute gained since the previous snapshot, null at 0m. */
  stagePace: number | null;
  /** Number of player snapshots averaged into this point. */
  samples: number;
  /** Cumulative average souls per source group key (`SOUL_SOURCE_GROUPS`). */
  sources: Record<string, number>;
}

export interface HeroSoulCheckpoint {
  minute: number;
  label: string;
  point: HeroSoulPoint;
}

export interface HeroSoulSourceShare {
  group: SoulSourceGroup;
  souls: number;
  share: number;
}

/**
 * Turns absolute-time `player-performance-curve` (`resolution: 0`) snapshots for one hero and an optional all-heroes
 * baseline into a match-clock series starting at 0m. Returns an empty array when fewer than three snapshots pass the
 * sample floor.
 */
export function buildHeroSoulCurve(
  heroPoints: readonly PlayerPerformanceCurvePoint[] | undefined,
  baselinePoints?: readonly PlayerPerformanceCurvePoint[],
): HeroSoulPoint[] {
  if (!heroPoints || heroPoints.length === 0) return [];

  const validHero = heroPoints
    .filter(
      (point) =>
        point.game_time > 0 &&
        point.game_time <= HERO_SOUL_CURVE_LAST_MINUTE * 60 &&
        point.samples >= HERO_SOUL_CURVE_MIN_SAMPLES,
    )
    .sort((a, b) => a.game_time - b.game_time);

  if (validHero.length < 3) return [];

  const baselineByTime = new Map<number, number>();
  for (const point of baselinePoints ?? []) {
    if (point.game_time > 0 && point.samples >= HERO_SOUL_CURVE_MIN_SAMPLES && point.net_worth_avg > 0) {
      baselineByTime.set(point.game_time, point.net_worth_avg);
    }
  }
  const hasBaseline = validHero.some((point) => baselineByTime.has(point.game_time));

  const zeroSources = Object.fromEntries(SOUL_SOURCE_GROUPS.map((group) => [group.key, 0]));
  const result: HeroSoulPoint[] = [
    {
      minute: 0,
      avg: 0,
      std: 0,
      low: 0,
      high: 0,
      band: [0, 0],
      baseline: hasBaseline ? 0 : null,
      diff: hasBaseline ? 0 : null,
      diffRatio: null,
      soulsPerMin: null,
      stagePace: null,
      samples: validHero[0].samples,
      sources: zeroSources,
    },
  ];

  for (const point of validHero) {
    const prev = result[result.length - 1];
    const minute = Math.round(point.game_time / 60);
    const avg = point.net_worth_avg;
    const std = Math.max(0, point.net_worth_std);
    const low = Math.max(0, avg - std);
    const high = avg + std;
    const baseline = baselineByTime.get(point.game_time) ?? null;
    const diff = baseline != null ? avg - baseline : null;
    const diffRatio = baseline != null && baseline > 0 ? avg / baseline - 1 : null;
    const deltaMinutes = minute - prev.minute;
    const sources: Record<string, number> = {};
    for (const group of SOUL_SOURCE_GROUPS) {
      sources[group.key] = curveGroupSouls(point, group);
    }
    result.push({
      minute,
      avg,
      std,
      low,
      high,
      band: [low, high],
      baseline,
      diff,
      diffRatio,
      soulsPerMin: minute > 0 ? avg / minute : null,
      stagePace: deltaMinutes > 0 ? Math.max(0, (avg - prev.avg) / deltaMinutes) : null,
      samples: point.samples,
      sources,
    });
  }

  return result;
}

/** Selects the stage benchmark checkpoints that exist in the hero's curve. */
export function selectHeroSoulCheckpoints(points: readonly HeroSoulPoint[]): HeroSoulCheckpoint[] {
  const byMinute = new Map(points.map((point) => [point.minute, point]));
  return HERO_SOUL_CHECKPOINTS.flatMap((checkpoint) => {
    const point = byMinute.get(checkpoint.minute);
    return point ? [{ ...checkpoint, point }] : [];
  });
}

/** Soul sources at a given point sorted from highest to lowest, with each group's share of total net worth. */
export function rankSoulSources(point: HeroSoulPoint): HeroSoulSourceShare[] {
  const total = point.avg > 0 ? point.avg : Object.values(point.sources).reduce((sum, value) => sum + value, 0);
  return SOUL_SOURCE_GROUPS.map((group) => {
    const souls = point.sources[group.key] ?? 0;
    return { group, souls, share: total > 0 ? souls / total : 0 };
  }).sort((a, b) => b.souls - a.souls);
}
