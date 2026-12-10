// A `QuerySpec` to DuckDB SQL for `/v1/sql`. Every name is checked against the table's schema and quoted, and every
// value is validated for its column's type and escaped, so nothing typed into the forms reaches the SQL raw.

import type { ExplorerColumn, ExplorerTable, LogicalType } from "./schema";
import {
  AGGREGATE_LABEL,
  type Aggregate,
  type Filter,
  type GroupBy,
  type Measure,
  type QuerySpec,
  MAX_LIMIT,
  TIME_BUCKET_LABEL,
} from "./spec";

/** What a result column is, known before the query runs (builder) or inferred from its values (SQL mode). */
export interface KnownColumn {
  key: string;
  label: string;
  type: LogicalType;
  /** A dimension is what rows are grouped or placed by; a measure is a number read off them. */
  role: "dimension" | "measure";
  identifier: boolean;
  /** The lake column it comes from: `hero_id` labels its values with hero names. */
  source?: string;
  /** A share (0–1) printed as a percent. */
  format?: "percent";
}

export type CompileResult = { ok: true; sql: string; columns: KnownColumn[] } | { ok: false; error: string };

/** `name` as a quoted identifier: `"stats.kills"`. */
export function quoteIdent(name: string): string {
  return `"${name.replace(/"/g, '""')}"`;
}

/** `value` as a string literal: `'O''Brien'`. */
export function quoteString(value: string): string {
  return `'${value.replace(/'/g, "''")}'`;
}

/** A name for an output column that needs no quoting to read: `avg_stats_kills`. */
function alias(...parts: string[]): string {
  return parts
    .join("_")
    .replace(/[^A-Za-z0-9_]+/g, "_")
    .replace(/_+/g, "_")
    .replace(/^_|_$/g, "");
}

const TIME_LITERAL = /^\d{4}-\d{2}-\d{2}([ T]\d{2}:\d{2}(:\d{2}(\.\d+)?)?)?(Z|[+-]\d{2}(:?\d{2})?)?$/;

/** One operand of a filter on `column`, or an error message. */
function literal(column: ExplorerColumn, raw: string): { ok: true; sql: string } | { ok: false; error: string } {
  const value = raw.trim();
  switch (column.storage) {
    case "number": {
      if (value === "" || !Number.isFinite(Number(value)))
        return { ok: false, error: `${column.name}: "${raw}" is not a number` };
      return { ok: true, sql: String(Number(value)) };
    }
    case "boolean": {
      const lower = value.toLowerCase();
      if (lower !== "true" && lower !== "false")
        return { ok: false, error: `${column.name}: "${raw}" is not true or false` };
      return { ok: true, sql: lower.toUpperCase() };
    }
    case "time": {
      if (!TIME_LITERAL.test(value))
        return { ok: false, error: `${column.name}: "${raw}" is not a date (YYYY-MM-DD or YYYY-MM-DD HH:MM)` };
      return { ok: true, sql: `TIMESTAMPTZ ${quoteString(value.replace("T", " "))}` };
    }
    case "string":
      return { ok: true, sql: quoteString(raw) };
    default:
      return { ok: false, error: `${column.name}: this column cannot be compared with a value` };
  }
}

const COMPARE_SQL = { eq: "=", neq: "<>", gt: ">", gte: ">=", lt: "<", lte: "<=" } as const;

/** Which filter operators fit a column. */
export function filterOpsFor(column: ExplorerColumn): Filter["op"][] {
  const nullOps: Filter["op"][] = ["is_null", "not_null"];
  switch (column.type) {
    case "temporal":
      return ["last_days", "gte", "lt", "between", ...nullOps];
    case "quantitative":
      return ["eq", "neq", "gt", "gte", "lt", "lte", "between", "in", ...nullOps];
    case "boolean":
      return ["eq", ...nullOps];
    case "categorical":
      return column.storage === "string" && !column.enumValues
        ? ["eq", "neq", "in", "not_in", "contains", ...nullOps]
        : ["eq", "neq", "in", "not_in", ...nullOps];
    default:
      return nullOps;
  }
}

function compileFilter(
  filter: Filter,
  column: ExplorerColumn,
): { ok: true; sql: string } | { ok: false; error: string } {
  if (!filterOpsFor(column).includes(filter.op))
    return { ok: false, error: `${column.name}: "${filter.op}" does not apply to this column` };
  const col = quoteIdent(column.name);
  const values = filter.values.filter((v) => v.trim() !== "");
  const lit = (raw: string) => literal(column, raw);
  switch (filter.op) {
    case "is_null":
      return { ok: true, sql: `${col} IS NULL` };
    case "not_null":
      return { ok: true, sql: `${col} IS NOT NULL` };
    case "last_days": {
      const days = Number(values[0]);
      if (!Number.isInteger(days) || days <= 0 || days > 36_500)
        return { ok: false, error: `${column.name}: the number of days must be a whole number above 0` };
      return { ok: true, sql: `${col} >= now() - INTERVAL ${days} DAY` };
    }
    case "contains": {
      if (values.length === 0) return { ok: false, error: `${column.name}: enter the text to look for` };
      return { ok: true, sql: `contains(${col}, ${quoteString(values[0])})` };
    }
    case "between": {
      if (values.length !== 2)
        return { ok: false, error: `${column.name}: "between" needs a lower and an upper bound` };
      const [lo, hi] = [lit(values[0]), lit(values[1])];
      if (!lo.ok) return lo;
      if (!hi.ok) return hi;
      return { ok: true, sql: `${col} BETWEEN ${lo.sql} AND ${hi.sql}` };
    }
    case "in":
    case "not_in": {
      if (values.length === 0) return { ok: false, error: `${column.name}: choose at least one value` };
      const parts: string[] = [];
      for (const v of values) {
        const l = lit(v);
        if (!l.ok) return l;
        parts.push(l.sql);
      }
      return { ok: true, sql: `${col} ${filter.op === "in" ? "IN" : "NOT IN"} (${parts.join(", ")})` };
    }
    default: {
      if (values.length === 0) return { ok: false, error: `${column.name}: enter a value` };
      const l = lit(values[0]);
      if (!l.ok) return l;
      return { ok: true, sql: `${col} ${COMPARE_SQL[filter.op]} ${l.sql}` };
    }
  }
}

/** Which aggregates fit a column (`count` needs none). */
export function aggregatesFor(column: ExplorerColumn | undefined): Aggregate[] {
  if (!column) return ["count"];
  switch (column.type) {
    case "quantitative":
      return ["sum", "avg", "min", "max", "median", "p90", "count_distinct"];
    case "temporal":
      return ["min", "max", "count_distinct"];
    case "boolean":
      return ["rate", "count_distinct"];
    case "categorical":
      return ["count_distinct"];
    case "nested":
      return column.storage === "list" ? ["avg_len"] : [];
  }
}

function compileMeasure(
  measure: Measure,
  table: ExplorerTable,
): { ok: true; sql: string; column: KnownColumn } | { ok: false; error: string } {
  if (measure.agg === "count") {
    return {
      ok: true,
      sql: "count(*)",
      column: { key: "count", label: "Count", type: "quantitative", role: "measure", identifier: false },
    };
  }
  const column = table.columns.find((c) => c.name === measure.column);
  if (!column) return { ok: false, error: `${AGGREGATE_LABEL[measure.agg]}: choose a column` };
  if (!aggregatesFor(column).includes(measure.agg))
    return { ok: false, error: `${AGGREGATE_LABEL[measure.agg]} does not apply to ${column.name}` };
  const col = quoteIdent(column.name);
  const sql = {
    count_distinct: `count(DISTINCT ${col})`,
    sum: `sum(${col})`,
    avg: `avg(${col})`,
    min: `min(${col})`,
    max: `max(${col})`,
    median: `median(${col})`,
    p90: `quantile_cont(${col}, 0.9)`,
    rate: `avg(${col}::INTEGER)`,
    avg_len: `avg(len(${col}))`,
  }[measure.agg];
  const type: LogicalType =
    (measure.agg === "min" || measure.agg === "max") && column.type === "temporal" ? "temporal" : "quantitative";
  const label = `${AGGREGATE_LABEL[measure.agg]} of ${column.name}`;
  return {
    ok: true,
    sql,
    column: {
      key: alias(measure.agg, column.name),
      label: measure.agg === "rate" ? `${column.name} rate` : label,
      type,
      role: "measure",
      identifier: false,
      source: column.name,
      ...(measure.agg === "rate" ? { format: "percent" as const } : {}),
    },
  };
}

function compileGroup(
  group: GroupBy,
  table: ExplorerTable,
): { ok: true; sql: string; column: KnownColumn } | { ok: false; error: string } {
  const column = table.columns.find((c) => c.name === group.column);
  if (!column) return { ok: false, error: `Group by: no column "${group.column}" in ${table.name}` };
  if (column.type === "nested") return { ok: false, error: `Group by: ${column.name} holds lists or maps` };
  const col = quoteIdent(column.name);
  if (column.type === "temporal") {
    const bucket = group.bucket ?? "day";
    return {
      ok: true,
      sql: `date_trunc('${bucket}', ${col})`,
      column: {
        key: alias(column.name, bucket),
        label: `${column.name} (${TIME_BUCKET_LABEL[bucket].toLowerCase()})`,
        type: "temporal",
        role: "dimension",
        identifier: false,
        source: column.name,
      },
    };
  }
  if (column.type === "quantitative" && group.bin) {
    if (!Number.isFinite(group.bin) || group.bin <= 0)
      return { ok: false, error: `Group by: the bin width of ${column.name} must be above 0` };
    return {
      ok: true,
      sql: `floor(${col} / ${group.bin}) * ${group.bin}`,
      column: {
        key: alias(column.name, "bin"),
        label: `${column.name} (per ${group.bin})`,
        type: "quantitative",
        role: "dimension",
        identifier: false,
        source: column.name,
      },
    };
  }
  return {
    ok: true,
    sql: col,
    column: {
      key: alias(column.name),
      label: column.name,
      // A plain number grouped on is a category of the result (kills = 3), placed in order.
      type: column.type === "quantitative" ? "quantitative" : column.type,
      role: "dimension",
      identifier: column.identifier,
      source: column.name,
    },
  };
}

/** The SQL of `spec` over `table`, with what each result column is, or the first problem found. */
export function compileSpec(spec: QuerySpec, table: ExplorerTable): CompileResult {
  if (spec.table !== table.name) return { ok: false, error: `The query reads ${spec.table}, not ${table.name}` };
  const select: string[] = [];
  const columns: KnownColumn[] = [];
  const add = (sql: string, column: KnownColumn) => {
    let key = column.key || "value";
    for (let n = 2; columns.some((c) => c.key === key); n += 1) key = `${column.key}_${n}`;
    select.push(sql === quoteIdent(key) ? sql : `${sql} AS ${quoteIdent(key)}`);
    columns.push({ ...column, key });
  };

  if (spec.mode === "aggregate") {
    if (spec.measures.length === 0) return { ok: false, error: "Add at least one measure" };
    for (const group of spec.groupBy) {
      const g = compileGroup(group, table);
      if (!g.ok) return g;
      add(g.sql, g.column);
    }
    for (const measure of spec.measures) {
      const m = compileMeasure(measure, table);
      if (!m.ok) return m;
      add(m.sql, m.column);
    }
  } else {
    if (spec.columns.length === 0) return { ok: false, error: "Choose at least one column to list" };
    for (const name of spec.columns) {
      const column = table.columns.find((c) => c.name === name);
      if (!column) return { ok: false, error: `No column "${name}" in ${table.name}` };
      add(quoteIdent(column.name), {
        key: column.name,
        label: column.name,
        type: column.type,
        role: column.type === "quantitative" ? "measure" : "dimension",
        identifier: column.identifier,
        source: column.name,
      });
    }
  }

  const where: string[] = [];
  for (const filter of spec.filters) {
    const column = table.columns.find((c) => c.name === filter.column);
    if (!column) return { ok: false, error: `Filter: no column "${filter.column}" in ${table.name}` };
    const f = compileFilter(filter, column);
    if (!f.ok) return f;
    where.push(f.sql);
  }

  const order =
    spec.orderBy && columns.some((c) => c.key === spec.orderBy?.key) ? spec.orderBy : defaultOrder(spec, columns);
  const limit = Math.min(Math.max(1, Math.floor(spec.limit)), MAX_LIMIT);

  const lines = [`SELECT ${select.join(", ")}`, `FROM ${quoteIdent(table.name)}`];
  if (where.length > 0) lines.push(`WHERE ${where.join("\n  AND ")}`);
  if (spec.mode === "aggregate" && spec.groupBy.length > 0) lines.push("GROUP BY ALL");
  if (order) lines.push(`ORDER BY ${quoteIdent(order.key)} ${order.dir.toUpperCase()}`);
  lines.push(`LIMIT ${limit}`);
  return { ok: true, sql: lines.join("\n"), columns };
}

/** Time in order; otherwise the first measure, largest first, so a limit keeps the top rows. */
function defaultOrder(spec: QuerySpec, columns: KnownColumn[]): QuerySpec["orderBy"] {
  if (spec.mode === "rows") return undefined;
  const time = columns.find((c) => c.role === "dimension" && c.type === "temporal");
  if (time) return { key: time.key, dir: "asc" };
  const measure = columns.find((c) => c.role === "measure");
  if (measure && spec.groupBy.length > 0) return { key: measure.key, dir: "desc" };
  return undefined;
}
