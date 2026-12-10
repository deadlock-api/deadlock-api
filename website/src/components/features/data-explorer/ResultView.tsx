import { Download } from "lucide-react";
import { useMemo } from "react";

import { ResultGrid } from "~/components/patterns/data-table/ResultGrid";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { Alert, AlertDescription } from "~/components/ui/alert";
import { Button } from "~/components/ui/button";
import { Field } from "~/components/ui/field";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "~/components/ui/select";
import { Inline, Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import { downloadCsv } from "~/lib/download-csv";

import type { KnownColumn } from "./compile";
import { formatValue } from "./format";
import { profileColumns, type ResultColumn, type ResultRow, valueText } from "./profile";
import {
  applyOverride,
  CHART_KIND_LABEL,
  type ChartKind,
  type ChartSpec,
  encodingOptions,
  recommendCharts,
} from "./recommend";
import { ResultChart } from "./ResultChart";
import { useValueNames } from "./useValueNames";

/** The reader's choice of chart and encodings, kept in the URL (`?viz=`). */
export type VizOverride = Partial<ChartSpec>;

/** Most rows the table draws; the CSV holds them all. */
const MAX_TABLE_ROWS = 500;

const NONE = "__none";
const ALL = "__all";

function csvField(text: string): string {
  return /[",\n\r]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

function toCsv(columns: readonly ResultColumn[], rows: readonly ResultRow[]): string {
  return [
    columns.map((c) => csvField(c.key)).join(","),
    ...rows.map((row) => columns.map((c) => csvField(valueText(row[c.key]))).join(",")),
  ].join("\n");
}

function EncodingSelect({
  label,
  value,
  options,
  onValueChange,
  extra,
}: {
  label: string;
  value: string | undefined;
  options: readonly ResultColumn[];
  onValueChange: (key: string) => void;
  /** A first choice that is not a column: "None", "All measures". */
  extra?: { value: string; label: string };
}) {
  return (
    <Field label={label} orientation="horizontal">
      <Select value={value ?? extra?.value ?? ""} onValueChange={onValueChange}>
        <SelectTrigger size="sm" className="w-auto max-w-56">
          <SelectValue placeholder="—" />
        </SelectTrigger>
        <SelectContent>
          {extra && <SelectItem value={extra.value}>{extra.label}</SelectItem>}
          {options.map((c) => (
            <SelectItem key={c.key} value={c.key}>
              {c.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </Field>
  );
}

/**
 * A query result as the chart that fits it best, with every other chart that fits one press away, the encodings to
 * change, the rows as a table and a CSV download.
 */
export function ResultView({
  rows,
  known,
  truncated,
  viz,
  onVizChange,
}: {
  rows: readonly ResultRow[];
  /** The builder's account of each column; a hand-written query's columns are inferred from the rows. */
  known?: readonly KnownColumn[];
  truncated: boolean;
  viz: VizOverride | null;
  onVizChange: (viz: VizOverride | null) => void;
}) {
  const columns = useMemo(() => profileColumns(rows, known), [rows, known]);
  const names = useValueNames(columns);
  const specs = useMemo(() => recommendCharts(columns, rows), [columns, rows]);
  const kind: ChartKind = specs.some((s) => s.kind === viz?.kind) && viz?.kind ? viz.kind : specs[0].kind;
  const base = specs.find((s) => s.kind === kind) ?? specs[0];
  const spec = viz?.kind === kind ? applyOverride(base, viz, columns) : base;
  const options = encodingOptions(kind, columns);
  const suggested = specs[0].kind;

  const setEncoding = (patch: VizOverride) =>
    onVizChange({ kind, x: spec.x, y: spec.y, ...(spec.series ? { series: spec.series } : {}), ...patch });

  if (rows.length === 0) {
    return <EmptyState variant="plain" title="No rows" description="The query ran and matched nothing." />;
  }

  const shownRows = rows.slice(0, MAX_TABLE_ROWS);

  return (
    <Stack gap={4} className="@container">
      <Inline gap={3} align="end" justify="between">
        <Field label="View">
          <Segmented
            size="sm"
            width="hug"
            value={kind}
            onValueChange={(next) => onVizChange(next === suggested ? null : { kind: next })}
          >
            {specs.map((s) => (
              <SegmentedItem key={s.kind} value={s.kind}>
                {CHART_KIND_LABEL[s.kind]}
              </SegmentedItem>
            ))}
          </Segmented>
        </Field>
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => downloadCsv("data-explorer.csv", toCsv(columns, rows))}
        >
          <Download />
          CSV
        </Button>
      </Inline>

      <Text variant="caption" tone="muted">
        {rows.length.toLocaleString("en-US")} row{rows.length === 1 ? "" : "s"} · suggested view:{" "}
        {CHART_KIND_LABEL[suggested]}
      </Text>

      {truncated && (
        <Alert variant="warning">
          <AlertDescription>
            The API returns at most 100,000 rows; the rest were cut off. Charts and the CSV show only these rows.
          </AlertDescription>
        </Alert>
      )}

      {kind !== "table" && kind !== "stat" && (
        <Inline gap={3}>
          {options.x.length > 0 && kind !== "histogram" && (
            <EncodingSelect label="X" value={spec.x} options={options.x} onValueChange={(x) => setEncoding({ x })} />
          )}
          {kind === "histogram" && (
            <EncodingSelect
              label="Values"
              value={spec.x}
              options={options.x}
              onValueChange={(x) => setEncoding({ x })}
            />
          )}
          {options.y.length > 0 && kind !== "histogram" && (
            <EncodingSelect
              label={kind === "heatmap" ? "Color" : "Y"}
              value={spec.series || kind === "scatter" || kind === "heatmap" || spec.y.length === 1 ? spec.y[0] : ALL}
              options={options.y}
              // Every measure at once only where they share the plot as series (no split column).
              extra={
                !spec.series && options.y.length > 1 && (kind === "line" || kind === "bar")
                  ? { value: ALL, label: "All measures" }
                  : undefined
              }
              onValueChange={(y) => setEncoding({ y: y === ALL ? options.y.map((c) => c.key) : [y] })}
            />
          )}
          {options.series.length > 0 && kind !== "bar" && (
            <EncodingSelect
              label={kind === "heatmap" ? "Rows" : "Split by"}
              value={spec.series}
              options={options.series.filter((c) => c.key !== spec.x)}
              extra={kind === "heatmap" || kind === "grouped-bar" ? undefined : { value: NONE, label: "None" }}
              onValueChange={(series) =>
                setEncoding(series === NONE ? { series: "", y: spec.y.slice(0, 1) } : { series, y: spec.y.slice(0, 1) })
              }
            />
          )}
        </Inline>
      )}

      {kind === "table" ? (
        <Stack gap={2}>
          <ResultGrid
            label="Query result"
            columns={columns.map((c) => ({ name: c.key, type: c.identifier ? "id" : c.type }))}
            rows={shownRows.map((row) => columns.map((c) => row[c.key]))}
            formatCell={(value, j) => formatValue(value, columns[j], names)}
          />
          {rows.length > MAX_TABLE_ROWS && (
            <Text variant="caption" tone="muted">
              The first {MAX_TABLE_ROWS} of {rows.length.toLocaleString("en-US")} rows; download the CSV for all of
              them.
            </Text>
          )}
        </Stack>
      ) : (
        <ResultChart spec={spec} columns={columns} rows={rows} names={names} />
      )}
    </Stack>
  );
}
