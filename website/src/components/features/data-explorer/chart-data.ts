// Query rows reshaped for each chart: points along x, one key per series, bins of a histogram, cells of a heatmap.
// Pure, so it is tested without a DOM. Kept free of `~/` imports so plain Node tests can load it.

import { formatValue, type ValueNames } from "./format";
import { numericValue, type ResultColumn, type ResultRow, valueText } from "./profile";
import { type ChartSpec, MAX_BARS, MAX_HEAT_SIDE, MAX_SERIES } from "./recommend";

/** One series of a chart: the data key it is read from and its legend name. */
export interface SeriesInfo {
  key: string;
  label: string;
}

export interface PivotData {
  /** One point per x value: `x` (a number for an ordered axis, the label for a category) plus one key per series. */
  points: Record<string, number | string | null>[];
  series: SeriesInfo[];
  /** Series or categories left out past the limits. */
  hidden: number;
  /** Whether x is a number axis (time or number) rather than categories. */
  numericX: boolean;
}

const keyOf = (value: unknown) => (value === null || value === undefined ? "∅" : valueText(value));

/** Rows to points along `spec.x`: one series per measure, or one per value of `spec.series` (the largest first). */
export function pivotRows(
  rows: readonly ResultRow[],
  columns: readonly ResultColumn[],
  spec: ChartSpec,
  names: ValueNames,
  opts: { maxCategories?: number; sortByValue?: boolean } = {},
): PivotData {
  const xCol = columns.find((c) => c.key === spec.x);
  if (!xCol) return { points: [], series: [], hidden: 0, numericX: false };
  const numericX = xCol.type === "temporal" || (xCol.type === "quantitative" && !xCol.identifier);
  const xValue = (row: ResultRow): number | string | null =>
    numericX ? numericValue(row[xCol.key], xCol.type) : formatValue(row[xCol.key], xCol, names) || "∅";
  const seriesCol = spec.series ? columns.find((c) => c.key === spec.series) : undefined;

  const byX = new Map<string, Record<string, number | string | null>>();
  const point = (row: ResultRow) => {
    const x = xValue(row);
    if (x === null) return null;
    const id = String(x);
    let p = byX.get(id);
    if (!p) {
      p = { x, _key: keyOf(row[xCol.key]) };
      byX.set(id, p);
    }
    return p;
  };

  let series: SeriesInfo[];
  let hidden = 0;
  if (seriesCol) {
    const measure = columns.find((c) => c.key === spec.y[0]);
    if (!measure) return { points: [], series: [], hidden: 0, numericX };
    const totals = new Map<string, { label: string; total: number }>();
    for (const row of rows) {
      const k = keyOf(row[seriesCol.key]);
      const v = numericValue(row[measure.key], measure.type) ?? 0;
      const entry = totals.get(k) ?? {
        label: formatValue(row[seriesCol.key], seriesCol, names) || "(empty)",
        total: 0,
      };
      entry.total += Math.abs(v);
      totals.set(k, entry);
    }
    const ranked = [...totals.entries()].sort((a, b) => b[1].total - a[1].total);
    hidden = Math.max(0, ranked.length - MAX_SERIES);
    series = ranked.slice(0, MAX_SERIES).map(([k, { label }]) => ({ key: `s:${k}`, label }));
    const kept = new Set(series.map((s) => s.key));
    for (const row of rows) {
      const sk = `s:${keyOf(row[seriesCol.key])}`;
      if (!kept.has(sk)) continue;
      const p = point(row);
      if (p) p[sk] = numericValue(row[measure.key], measure.type);
    }
  } else {
    series = spec.y
      .map((key) => columns.find((c) => c.key === key))
      .filter((c): c is ResultColumn => !!c)
      .slice(0, MAX_SERIES)
      .map((c) => ({ key: `m:${c.key}`, label: c.label }));
    for (const row of rows) {
      const p = point(row);
      if (!p) continue;
      for (const s of series) {
        const col = columns.find((c) => `m:${c.key}` === s.key);
        if (col) p[s.key] = numericValue(row[col.key], col.type);
      }
    }
  }

  let points = [...byX.values()];
  if (numericX) points.sort((a, b) => Number(a.x) - Number(b.x));
  else if (opts.sortByValue && series[0]) {
    const first = series[0].key;
    points.sort((a, b) => Number(b[first] ?? -Infinity) - Number(a[first] ?? -Infinity));
  }
  const max = opts.maxCategories ?? (numericX ? Infinity : MAX_BARS);
  if (points.length > max) {
    hidden += points.length - max;
    points = points.slice(0, max);
  }
  // Every series key on every point, so a missing value is a gap (null), not an absent key Recharts may bridge.
  for (const p of points) for (const s of series) if (!(s.key in p)) p[s.key] = null;
  return { points, series, hidden, numericX };
}

/** Steps of 1, 2, 2.5 or 5 times a power of ten: the bin width that gives about `target` bins over `span`. */
function niceStep(span: number, target: number): number {
  const raw = span / target;
  const power = 10 ** Math.floor(Math.log10(raw));
  const step = [1, 2, 2.5, 5, 10].find((m) => m * power >= raw) ?? 10;
  return step * power;
}

export interface HistogramBin {
  from: number;
  to: number;
  count: number;
  label: string;
}

/** The values of `column` counted into about `target` bins of a round width. */
export function histogram(
  rows: readonly ResultRow[],
  column: ResultColumn,
  target = 24,
  format: (n: number) => string = String,
): HistogramBin[] {
  const values = rows.map((r) => numericValue(r[column.key], column.type)).filter((v): v is number => v !== null);
  if (values.length === 0) return [];
  let min = Infinity;
  let max = -Infinity;
  for (const v of values) {
    min = Math.min(min, v);
    max = Math.max(max, v);
  }
  if (min === max) return [{ from: min, to: max, count: values.length, label: format(min) }];
  const integers = values.every(Number.isInteger);
  let step = niceStep(max - min, target);
  if (integers) step = Math.max(1, Math.ceil(step));
  const start = Math.floor(min / step) * step;
  const count = Math.floor((max - start) / step) + 1;
  const bins: HistogramBin[] = Array.from({ length: count }, (_, i) => {
    const from = start + i * step;
    const to = from + step;
    const label = integers && step === 1 ? format(from) : `${format(from)}–${format(to)}`;
    return { from, to, count: 0, label };
  });
  for (const v of values) {
    const i = Math.min(count - 1, Math.floor((v - start) / step));
    const bin = bins[i];
    if (bin) bin.count += 1;
  }
  return bins;
}

export interface HeatData {
  rows: { key: string; label: string }[];
  columns: { key: string; label: string }[];
  /** `${row}|${column}` → value. */
  values: Map<string, number>;
  min: number;
  max: number;
  hidden: number;
}

/** A measure over two dimensions as a grid: rows of `spec.series`, columns of `spec.x`. */
export function heatGrid(
  rows: readonly ResultRow[],
  columns: readonly ResultColumn[],
  spec: ChartSpec,
  names: ValueNames,
): HeatData {
  const xCol = columns.find((c) => c.key === spec.x);
  const yCol = columns.find((c) => c.key === spec.series);
  const measure = columns.find((c) => c.key === spec.y[0]);
  const empty = { rows: [], columns: [], values: new Map(), min: 0, max: 0, hidden: 0 };
  if (!xCol || !yCol || !measure) return empty;
  const ordered = (c: ResultColumn) => c.type === "temporal" || (c.type === "quantitative" && !c.identifier);
  const axis = (col: ResultColumn) => {
    const seen = new Map<string, { key: string; label: string; sort: number; total: number }>();
    for (const row of rows) {
      const key = keyOf(row[col.key]);
      const entry = seen.get(key) ?? {
        key,
        label: formatValue(row[col.key], col, names) || "(empty)",
        sort: numericValue(row[col.key], col.type) ?? 0,
        total: 0,
      };
      entry.total += Math.abs(numericValue(row[measure.key], measure.type) ?? 0);
      seen.set(key, entry);
    }
    const list = [...seen.values()].sort((a, b) => (ordered(col) ? a.sort - b.sort : b.total - a.total));
    return { list: list.slice(0, MAX_HEAT_SIDE), hidden: Math.max(0, list.length - MAX_HEAT_SIDE) };
  };
  const xs = axis(xCol);
  const ys = axis(yCol);
  const values = new Map<string, number>();
  let min = Infinity;
  let max = -Infinity;
  for (const row of rows) {
    const v = numericValue(row[measure.key], measure.type);
    if (v === null) continue;
    values.set(`${keyOf(row[yCol.key])}|${keyOf(row[xCol.key])}`, v);
    min = Math.min(min, v);
    max = Math.max(max, v);
  }
  return {
    rows: ys.list.map(({ key, label }) => ({ key, label })),
    columns: xs.list.map(({ key, label }) => ({ key, label })),
    values,
    min: min <= max ? min : 0,
    max: min <= max ? max : 0,
    hidden: xs.hidden + ys.hidden,
  };
}
