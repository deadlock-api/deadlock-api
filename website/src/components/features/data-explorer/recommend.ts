// Which charts fit a query result, best first: from the column types (time, category, number), how many distinct
// values each has, and whether every row is one group (aggregated) or a raw observation.

import type { ResultColumn, ResultRow } from "./profile";

export const CHART_KINDS = ["stat", "line", "bar", "grouped-bar", "heatmap", "scatter", "histogram", "table"] as const;
export type ChartKind = (typeof CHART_KINDS)[number];

export const CHART_KIND_LABEL: Record<ChartKind, string> = {
  stat: "Numbers",
  line: "Line",
  bar: "Bar",
  "grouped-bar": "Grouped bar",
  heatmap: "Heatmap",
  scatter: "Scatter",
  histogram: "Histogram",
  table: "Table",
};

export interface ChartSpec {
  kind: ChartKind;
  /** The column along the x axis (the category axis of a bar chart, the columns of a heatmap). */
  x?: string;
  /** The measures drawn; a scatter plot's y axis; a heatmap's value. */
  y: string[];
  /** The column that splits the marks into colored series (the rows of a heatmap). */
  series?: string;
}

/** Most series a chart colors apart: one each of the categorical palette. */
export const MAX_SERIES = 8;
/** Most bars a bar chart shows; the rest are left out and said so. */
export const MAX_BARS = 40;
/** Most cells along one side of a heatmap. */
export const MAX_HEAT_SIDE = 60;

/** Whether no two rows share the same values of `dims`: each row is one group, as a GROUP BY returns. */
export function isAggregated(rows: readonly ResultRow[], dims: readonly ResultColumn[]): boolean {
  if (dims.length === 0) return rows.length <= 1;
  const seen = new Set<string>();
  for (const row of rows) {
    const key = JSON.stringify(dims.map((d) => row[d.key] ?? null));
    if (seen.has(key)) return false;
    seen.add(key);
  }
  return true;
}

const isMeasure = (c: ResultColumn) => c.role === "measure" && c.type === "quantitative";
const isDim = (c: ResultColumn) => c.role === "dimension" && c.type !== "nested";
/** Ordered dimensions read left to right: time, then numbers (bins). */
const isOrdered = (c: ResultColumn) => c.type === "temporal" || c.type === "quantitative";

/** Every chart that fits the result, best first; the table is always last. */
export function recommendCharts(columns: readonly ResultColumn[], rows: readonly ResultRow[]): ChartSpec[] {
  const specs: ChartSpec[] = [];
  const add = (spec: ChartSpec) => {
    if (!specs.some((s) => s.kind === spec.kind)) specs.push(spec);
  };
  const measures = columns.filter(isMeasure);
  const dims = columns.filter(isDim);
  const rowCount = rows.length;

  if (rowCount === 0 || columns.length === 0) return [{ kind: "table", y: [] }];

  if (rowCount === 1 && measures.length > 0) {
    add({ kind: "stat", y: measures.map((m) => m.key) });
  }

  const aggregated = isAggregated(rows, dims);
  // One measure a chart: two measures of different scales on one y axis mislead. The user can pick another.
  const y = measures.slice(0, 1).map((m) => m.key);

  if (aggregated && measures.length > 0 && rowCount > 1) {
    const time = dims.find((d) => d.type === "temporal");
    const ordered = time ?? dims.find(isOrdered);
    if (dims.length === 1) {
      const [dim] = dims;
      if (isOrdered(dim)) {
        add({ kind: "line", x: dim.key, y });
        add({ kind: "bar", x: dim.key, y });
      } else {
        add({ kind: "bar", x: dim.key, y });
      }
    } else if (dims.length >= 2) {
      const [a, b] = dims;
      // Time or another ordered dimension runs along x; the other one splits the series.
      const x = ordered ?? (a.distinct >= b.distinct ? a : b);
      const other = x === a ? b : a;
      const measure = measures[0].key;
      if (isOrdered(x) && other.distinct <= MAX_SERIES) {
        add({ kind: "line", x: x.key, y: [measure], series: other.key });
        add({ kind: "grouped-bar", x: x.key, y: [measure], series: other.key });
        add({ kind: "heatmap", x: x.key, y: [measure], series: other.key });
      } else if (Math.min(a.distinct, b.distinct) <= MAX_SERIES) {
        const series = a.distinct <= b.distinct ? a : b;
        const along = series === a ? b : a;
        add({ kind: "grouped-bar", x: along.key, y: [measure], series: series.key });
        add({ kind: "heatmap", x: along.key, y: [measure], series: series.key });
        if (isOrdered(along)) add({ kind: "line", x: along.key, y: [measure], series: series.key });
      } else {
        add({ kind: "heatmap", x: x.key, y: [measure], series: other.key });
      }
    }
  }

  if (measures.length >= 2 && rowCount > 1) {
    const color = dims.find((d) => d.type !== "temporal" && d.distinct <= MAX_SERIES);
    add({ kind: "scatter", x: measures[0].key, y: [measures[1].key], ...(color ? { series: color.key } : {}) });
  }
  if (measures.length >= 1 && rowCount > 1 && (!aggregated || dims.length === 0)) {
    add({ kind: "histogram", x: measures[0].key, y: [] });
  }
  if (measures.length >= 1 && rowCount > 1 && !aggregated) {
    // Raw rows of a category and a number: the number's distribution per category is a histogram's job; the plain
    // scatter of the number over time still reads.
    const time = dims.find((d) => d.type === "temporal");
    if (time) add({ kind: "scatter", x: time.key, y: [measures[0].key] });
  }
  if (rowCount === 1 && measures.length > 0 && dims.length > 0) {
    add({ kind: "bar", x: dims[0].key, y });
  }
  add({ kind: "table", y: [] });
  return specs;
}

/** The columns a spec's encodings may take, by slot. */
export function encodingOptions(
  kind: ChartKind,
  columns: readonly ResultColumn[],
): { x: ResultColumn[]; y: ResultColumn[]; series: ResultColumn[] } {
  const measures = columns.filter(isMeasure);
  const dims = columns.filter(isDim);
  switch (kind) {
    case "line":
      return { x: dims.filter(isOrdered), y: measures, series: dims.filter((d) => d.distinct <= MAX_SERIES) };
    case "bar":
      return { x: dims, y: measures, series: [] };
    case "grouped-bar":
    case "heatmap":
      return { x: dims, y: measures, series: dims };
    case "scatter":
      return {
        x: [...measures, ...dims.filter((d) => d.type === "temporal")],
        y: measures,
        series: dims.filter((d) => d.type !== "temporal" && d.distinct <= MAX_SERIES),
      };
    case "histogram":
      return { x: measures, y: [], series: [] };
    default:
      return { x: [], y: measures, series: [] };
  }
}

/** `base` with the user's choices laid over it, where they still name columns that fit. */
export function applyOverride(
  base: ChartSpec,
  override: Partial<ChartSpec> | null,
  columns: readonly ResultColumn[],
): ChartSpec {
  if (!override) return base;
  const options = encodingOptions(base.kind, columns);
  const has = (list: ResultColumn[], key: string | undefined) => key !== undefined && list.some((c) => c.key === key);
  const spec: ChartSpec = { ...base };
  if (has(options.x, override.x)) spec.x = override.x;
  if (override.y && override.y.length > 0 && override.y.every((k) => has(options.y, k))) spec.y = override.y;
  if (override.series === "") delete spec.series;
  else if (has(options.series, override.series) && override.series !== spec.x) spec.series = override.series;
  if (spec.series === spec.x) delete spec.series;
  return spec;
}
