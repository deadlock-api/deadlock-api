// A query built from the explorer's forms: what it reads, how it filters, groups and aggregates. It round-trips
// through the URL (`?spec=`), so `parseSpec` checks every field of untrusted JSON. Kept free of `~/` imports so plain
// Node tests can load it.

export const FILTER_OPS = [
  "eq",
  "neq",
  "in",
  "not_in",
  "gt",
  "gte",
  "lt",
  "lte",
  "between",
  "last_days",
  "contains",
  "is_null",
  "not_null",
] as const;
export type FilterOp = (typeof FILTER_OPS)[number];

export const TIME_BUCKETS = ["hour", "day", "week", "month"] as const;
export type TimeBucket = (typeof TIME_BUCKETS)[number];

export const AGGREGATES = [
  "count",
  "count_distinct",
  "sum",
  "avg",
  "min",
  "max",
  "median",
  "p90",
  "rate",
  "avg_len",
] as const;
export type Aggregate = (typeof AGGREGATES)[number];

export interface Filter {
  column: string;
  op: FilterOp;
  /** The operand(s) as typed: one for `eq`, two for `between`, any number for `in`, none for `is_null`. */
  values: string[];
}

export interface GroupBy {
  column: string;
  /** A time column's bucket. */
  bucket?: TimeBucket;
  /** A number column's bin width. */
  bin?: number;
}

export interface Measure {
  agg: Aggregate;
  /** Every aggregate but `count` reads a column. */
  column?: string;
}

export interface QuerySpec {
  table: string;
  /** `aggregate` groups and aggregates; `rows` lists the chosen columns of matching rows. */
  mode: "aggregate" | "rows";
  filters: Filter[];
  groupBy: GroupBy[];
  measures: Measure[];
  /** The columns of `rows` mode. */
  columns: string[];
  /** An output column's name; the default orders time ascending and the first measure descending. */
  orderBy?: { key: string; dir: "asc" | "desc" };
  limit: number;
}

export const DEFAULT_LIMIT = 1000;
export const MAX_LIMIT = 100_000;
export const MAX_GROUP_BY = 2;
export const MAX_MEASURES = 6;
/** The time window a large table starts with. */
export const DEFAULT_WINDOW_DAYS = 7;

export const AGGREGATE_LABEL: Record<Aggregate, string> = {
  count: "Count",
  count_distinct: "Distinct count",
  sum: "Sum",
  avg: "Average",
  min: "Minimum",
  max: "Maximum",
  median: "Median",
  p90: "90th percentile",
  rate: "Rate (share true)",
  avg_len: "Average length",
};

export const FILTER_OP_LABEL: Record<FilterOp, string> = {
  eq: "is",
  neq: "is not",
  in: "is any of",
  not_in: "is none of",
  gt: ">",
  gte: "≥",
  lt: "<",
  lte: "≤",
  between: "between",
  last_days: "in the last N days",
  contains: "contains",
  is_null: "is empty",
  not_null: "is not empty",
};

export const TIME_BUCKET_LABEL: Record<TimeBucket, string> = {
  hour: "Hour",
  day: "Day",
  week: "Week",
  month: "Month",
};

/** A new query of `table`: a count over the last week when the table is large and has a time column. */
export function defaultSpec(table: string, opts: { timeColumn?: string; large?: boolean } = {}): QuerySpec {
  const window =
    opts.timeColumn && opts.large
      ? [{ column: opts.timeColumn, op: "last_days" as const, values: [String(DEFAULT_WINDOW_DAYS)] }]
      : [];
  return {
    table,
    mode: "aggregate",
    filters: window,
    groupBy: opts.timeColumn ? [{ column: opts.timeColumn, bucket: "day" }] : [],
    measures: [{ agg: "count" }],
    columns: [],
    limit: DEFAULT_LIMIT,
  };
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);
const isString = (v: unknown): v is string => typeof v === "string";
const oneOf = <T extends string>(list: readonly T[], v: unknown): v is T => isString(v) && list.includes(v as T);

/** `json` as a `QuerySpec`, or null when any field is missing or malformed. Column names are checked at compile. */
export function parseSpec(json: unknown): QuerySpec | null {
  if (!isObject(json) || !isString(json.table) || !oneOf(["aggregate", "rows"] as const, json.mode)) return null;
  const { filters, groupBy, measures, columns, orderBy, limit } = json;
  if (!Array.isArray(filters) || !Array.isArray(groupBy) || !Array.isArray(measures) || !Array.isArray(columns))
    return null;
  const parsedFilters: Filter[] = [];
  for (const f of filters) {
    if (!isObject(f) || !isString(f.column) || !oneOf(FILTER_OPS, f.op)) return null;
    if (!Array.isArray(f.values) || !f.values.every(isString)) return null;
    parsedFilters.push({ column: f.column, op: f.op, values: f.values });
  }
  const parsedGroups: GroupBy[] = [];
  for (const g of groupBy.slice(0, MAX_GROUP_BY)) {
    if (!isObject(g) || !isString(g.column)) return null;
    const group: GroupBy = { column: g.column };
    if (g.bucket !== undefined) {
      if (!oneOf(TIME_BUCKETS, g.bucket)) return null;
      group.bucket = g.bucket;
    }
    if (g.bin !== undefined) {
      if (typeof g.bin !== "number" || !(g.bin > 0)) return null;
      group.bin = g.bin;
    }
    parsedGroups.push(group);
  }
  const parsedMeasures: Measure[] = [];
  for (const m of measures.slice(0, MAX_MEASURES)) {
    if (!isObject(m) || !oneOf(AGGREGATES, m.agg)) return null;
    if (m.column !== undefined && !isString(m.column)) return null;
    parsedMeasures.push(m.column === undefined ? { agg: m.agg } : { agg: m.agg, column: m.column });
  }
  if (!columns.every(isString)) return null;
  const spec: QuerySpec = {
    table: json.table,
    mode: json.mode,
    filters: parsedFilters,
    groupBy: parsedGroups,
    measures: parsedMeasures,
    columns,
    limit:
      typeof limit === "number" && Number.isInteger(limit) && limit > 0 ? Math.min(limit, MAX_LIMIT) : DEFAULT_LIMIT,
  };
  if (orderBy !== undefined) {
    if (!isObject(orderBy) || !isString(orderBy.key) || !oneOf(["asc", "desc"] as const, orderBy.dir)) return null;
    spec.orderBy = { key: orderBy.key, dir: orderBy.dir };
  }
  return spec;
}
