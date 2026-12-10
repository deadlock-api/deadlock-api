import { Plus, TriangleAlert, X } from "lucide-react";

import { FilteredSelectOption, FilteredSelectPopover } from "~/components/patterns/filter-bar/FilteredSelectPopover";
import { Alert, AlertDescription, AlertTitle } from "~/components/ui/alert";
import { Button } from "~/components/ui/button";
import { Field } from "~/components/ui/field";
import { Heading, useNextHeadingLevel } from "~/components/ui/heading";
import { Input } from "~/components/ui/input";
import { Segmented, SegmentedItem } from "~/components/ui/segmented";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "~/components/ui/select";
import { Inline, Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";

import { aggregatesFor, compileSpec, filterOpsFor } from "./compile";
import type { ExplorerColumn, ExplorerTable } from "./schema";
import {
  AGGREGATE_LABEL,
  type Aggregate,
  DEFAULT_WINDOW_DAYS,
  defaultSpec,
  FILTER_OP_LABEL,
  type Filter,
  type FilterOp,
  type GroupBy,
  MAX_GROUP_BY,
  MAX_LIMIT,
  MAX_MEASURES,
  type Measure,
  type QuerySpec,
  TIME_BUCKET_LABEL,
  TIME_BUCKETS,
  type TimeBucket,
} from "./spec";

const TYPE_LABEL: Record<ExplorerColumn["type"], string> = {
  quantitative: "number",
  temporal: "time",
  categorical: "category",
  boolean: "yes/no",
  nested: "list",
};

function columnTypeLabel(column: ExplorerColumn): string {
  return column.identifier ? "id" : TYPE_LABEL[column.type];
}

/** One column choice: the name, and its kind in muted text. */
function ColumnItem({ column }: { column: ExplorerColumn }) {
  return (
    <SelectItem value={column.name} textValue={column.name}>
      <span className="font-mono">{column.name}</span>
      <span className="text-xs text-muted-foreground">{columnTypeLabel(column)}</span>
    </SelectItem>
  );
}

function ColumnSelect({
  columns,
  value,
  onValueChange,
  label,
  placeholder = "Column",
}: {
  columns: readonly ExplorerColumn[];
  value: string | undefined;
  onValueChange: (name: string) => void;
  label: string;
  placeholder?: string;
}) {
  return (
    <Select value={value ?? ""} onValueChange={onValueChange}>
      <SelectTrigger size="sm" aria-label={label} className="w-full min-w-0 @md:w-56">
        <SelectValue placeholder={placeholder} />
      </SelectTrigger>
      <SelectContent>
        {columns.map((column) => (
          <ColumnItem key={column.name} column={column} />
        ))}
      </SelectContent>
    </Select>
  );
}

function RemoveButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <Button type="button" variant="ghost" size="icon-sm" aria-label={label} title={label} onClick={onClick}>
      <X />
    </Button>
  );
}

function AddButton({ children, ...props }: React.ComponentProps<typeof Button>) {
  return (
    <Button type="button" variant="outline" size="sm" {...props}>
      <Plus />
      {children}
    </Button>
  );
}

/** The operand(s) of one filter, shaped by its column and operator. */
function FilterValues({
  column,
  filter,
  index,
  onValuesChange,
}: {
  column: ExplorerColumn;
  filter: Filter;
  index: number;
  onValuesChange: (values: string[]) => void;
}) {
  const name = `Filter ${index + 1} value`;
  const { op, values } = filter;
  if (op === "is_null" || op === "not_null") return null;
  if (op === "last_days") {
    return (
      <Inline gap={2} wrap="nowrap">
        <Input
          size="sm"
          type="number"
          min={1}
          inputMode="numeric"
          aria-label={`${name}: days`}
          value={values[0] ?? ""}
          onChange={(event) => onValuesChange([event.target.value])}
          className="w-24"
        />
        <Text variant="caption" tone="muted">
          days
        </Text>
      </Inline>
    );
  }
  if (column.type === "boolean") {
    return (
      <Segmented
        size="sm"
        width="hug"
        aria-label={name}
        value={values[0] === "false" ? "false" : values[0] === "true" ? "true" : ""}
        onValueChange={(next) => onValuesChange([next])}
      >
        <SegmentedItem value="true">Yes</SegmentedItem>
        <SegmentedItem value="false">No</SegmentedItem>
      </Segmented>
    );
  }
  if (column.enumValues && (op === "in" || op === "not_in")) {
    return (
      <FilteredSelectPopover<string>
        size="sm"
        aria-label={name}
        emptyLabel="Choose values…"
        value={values}
        onValueChange={onValuesChange}
      >
        {column.enumValues.map((v) => (
          <FilteredSelectOption key={v} value={v} textValue={v}>
            {v}
          </FilteredSelectOption>
        ))}
      </FilteredSelectPopover>
    );
  }
  if (column.enumValues) {
    return (
      <Select value={values[0] ?? ""} onValueChange={(next) => onValuesChange([next])}>
        <SelectTrigger size="sm" aria-label={name} className="w-full min-w-0 @md:w-44">
          <SelectValue placeholder="Value" />
        </SelectTrigger>
        <SelectContent>
          {column.enumValues.map((v) => (
            <SelectItem key={v} value={v}>
              {v}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    );
  }
  const placeholder = column.type === "temporal" ? "YYYY-MM-DD" : column.storage === "number" ? "0" : "Text";
  const numeric = column.storage === "number";
  if (op === "between") {
    return (
      <Inline gap={2} wrap="nowrap">
        <Input
          size="sm"
          aria-label={`${name}: from`}
          placeholder={placeholder}
          inputMode={numeric ? "decimal" : undefined}
          value={values[0] ?? ""}
          onChange={(event) => onValuesChange([event.target.value, values[1] ?? ""])}
          className="w-32"
        />
        <Text variant="caption" tone="muted">
          and
        </Text>
        <Input
          size="sm"
          aria-label={`${name}: to`}
          placeholder={placeholder}
          inputMode={numeric ? "decimal" : undefined}
          value={values[1] ?? ""}
          onChange={(event) => onValuesChange([values[0] ?? "", event.target.value])}
          className="w-32"
        />
      </Inline>
    );
  }
  if (op === "in" || op === "not_in") {
    return (
      <Input
        size="sm"
        aria-label={`${name}s, separated by commas`}
        placeholder={numeric ? "1, 2, 3" : "a, b, c"}
        value={values.join(",")}
        onChange={(event) => onValuesChange(event.target.value.split(","))}
        className="w-full @md:w-56"
      />
    );
  }
  return (
    <Input
      size="sm"
      aria-label={name}
      placeholder={placeholder}
      inputMode={numeric ? "decimal" : undefined}
      value={values[0] ?? ""}
      onChange={(event) => onValuesChange([event.target.value])}
      className="w-full @md:w-44"
    />
  );
}

/** A filter on a new column: its first operator, and a week for a time column. */
function newFilter(column: ExplorerColumn): Filter {
  const op = filterOpsFor(column)[0];
  return { column: column.name, op, values: op === "last_days" ? [String(DEFAULT_WINDOW_DAYS)] : [] };
}

function FilterRow({
  columns,
  filter,
  index,
  onFilterChange,
  onRemove,
}: {
  columns: readonly ExplorerColumn[];
  filter: Filter;
  index: number;
  onFilterChange: (filter: Filter) => void;
  onRemove: () => void;
}) {
  const column = columns.find((c) => c.name === filter.column);
  const ops = column ? filterOpsFor(column) : [];
  return (
    <Inline gap={2} align="center">
      <ColumnSelect
        columns={columns}
        value={filter.column}
        label={`Filter ${index + 1} column`}
        onValueChange={(name) => {
          const next = columns.find((c) => c.name === name);
          if (next) onFilterChange(newFilter(next));
        }}
      />
      {column && (
        <>
          <Select
            value={filter.op}
            onValueChange={(op) =>
              onFilterChange({
                ...filter,
                op: op as FilterOp,
                values: op === "last_days" ? [String(DEFAULT_WINDOW_DAYS)] : op === filter.op ? filter.values : [],
              })
            }
          >
            <SelectTrigger size="sm" aria-label={`Filter ${index + 1} condition`} className="w-auto">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {ops.map((op) => (
                <SelectItem key={op} value={op}>
                  {FILTER_OP_LABEL[op]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FilterValues
            column={column}
            filter={filter}
            index={index}
            onValuesChange={(values) => onFilterChange({ ...filter, values })}
          />
        </>
      )}
      <RemoveButton label={`Remove filter ${index + 1}`} onClick={onRemove} />
    </Inline>
  );
}

function GroupRow({
  columns,
  group,
  index,
  onGroupChange,
  onRemove,
}: {
  columns: readonly ExplorerColumn[];
  group: GroupBy;
  index: number;
  onGroupChange: (group: GroupBy) => void;
  onRemove: () => void;
}) {
  const column = columns.find((c) => c.name === group.column);
  return (
    <Inline gap={2} align="center">
      <ColumnSelect
        columns={columns}
        value={group.column}
        label={`Group ${index + 1} column`}
        onValueChange={(name) => {
          const next = columns.find((c) => c.name === name);
          onGroupChange(next?.type === "temporal" ? { column: name, bucket: "day" } : { column: name });
        }}
      />
      {column?.type === "temporal" && (
        <Select
          value={group.bucket ?? "day"}
          onValueChange={(bucket) => onGroupChange({ column: group.column, bucket: bucket as TimeBucket })}
        >
          <SelectTrigger size="sm" aria-label={`Group ${index + 1} time bucket`} className="w-auto">
            <span className="text-muted-foreground">per</span>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {TIME_BUCKETS.map((bucket) => (
              <SelectItem key={bucket} value={bucket}>
                {TIME_BUCKET_LABEL[bucket]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )}
      {column?.type === "quantitative" && (
        <Inline gap={2} wrap="nowrap">
          <Text variant="caption" tone="muted">
            bins of
          </Text>
          <Input
            size="sm"
            type="number"
            min={0}
            inputMode="decimal"
            aria-label={`Group ${index + 1} bin width (empty for every value)`}
            placeholder="each"
            value={group.bin ?? ""}
            onChange={(event) => {
              const bin = Number(event.target.value);
              onGroupChange(bin > 0 ? { column: group.column, bin } : { column: group.column });
            }}
            className="w-24"
          />
        </Inline>
      )}
      <RemoveButton label={`Remove group ${index + 1}`} onClick={onRemove} />
    </Inline>
  );
}

function MeasureRow({
  columns,
  measure,
  index,
  onMeasureChange,
  onRemove,
}: {
  columns: readonly ExplorerColumn[];
  measure: Measure;
  index: number;
  onMeasureChange: (measure: Measure) => void;
  onRemove?: () => void;
}) {
  const column = columns.find((c) => c.name === measure.column);
  // Every aggregate any column of the table takes, then the columns that take the chosen one.
  const aggregates: Aggregate[] = [
    "count",
    ...(["sum", "avg", "median", "p90", "min", "max", "rate", "count_distinct", "avg_len"] as const).filter((agg) =>
      columns.some((c) => aggregatesFor(c).includes(agg)),
    ),
  ];
  const fitting = columns.filter((c) => aggregatesFor(c).includes(measure.agg));
  return (
    <Inline gap={2} align="center">
      <Select
        value={measure.agg}
        onValueChange={(next) => {
          const agg = next as Aggregate;
          if (agg === "count") return onMeasureChange({ agg });
          const keep = column && aggregatesFor(column).includes(agg) ? column.name : undefined;
          const first = columns.find((c) => aggregatesFor(c).includes(agg) && !c.identifier)?.name;
          onMeasureChange({ agg, column: keep ?? first });
        }}
      >
        <SelectTrigger size="sm" aria-label={`Measure ${index + 1} aggregate`} className="w-auto">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {aggregates.map((agg) => (
            <SelectItem key={agg} value={agg}>
              {AGGREGATE_LABEL[agg]}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      {measure.agg !== "count" && (
        <>
          <Text variant="caption" tone="muted">
            of
          </Text>
          <ColumnSelect
            columns={fitting}
            value={measure.column}
            label={`Measure ${index + 1} column`}
            onValueChange={(name) => onMeasureChange({ agg: measure.agg, column: name })}
          />
        </>
      )}
      {onRemove && <RemoveButton label={`Remove measure ${index + 1}`} onClick={onRemove} />}
    </Inline>
  );
}

function Block({ title, children }: { title: string; children: React.ReactNode }) {
  const level = useNextHeadingLevel();
  return (
    <Stack gap={2}>
      <Heading as={level} size="xs" className="eyebrow text-muted-foreground">
        {title}
      </Heading>
      {children}
    </Stack>
  );
}

const replaceAt = <T,>(list: readonly T[], index: number, item: T) => list.map((x, i) => (i === index ? item : x));
const removeAt = <T,>(list: readonly T[], index: number) => list.filter((_, i) => i !== index);

/**
 * The query as forms: the table, its filters, what to group by and what to measure (or which columns to list), the
 * order and the row limit. Controlled: every edit hands back a whole new spec.
 */
export function QueryBuilder({
  tables,
  value,
  onValueChange,
}: {
  tables: readonly ExplorerTable[];
  value: QuerySpec;
  onValueChange: (spec: QuerySpec) => void;
}) {
  const table = tables.find((t) => t.name === value.table);
  const columns = table?.columns ?? [];
  const groupable = columns.filter((c) => c.type !== "nested");
  const filterable = columns.filter((c) => filterOpsFor(c).length > 2 || c.type === "nested");
  const set = (patch: Partial<QuerySpec>) => onValueChange({ ...value, ...patch });
  const compiled = table ? compileSpec(value, table) : null;
  const outputs = compiled?.ok ? compiled.columns : [];
  const windowed =
    !table?.large ||
    value.filters.some(
      (f) =>
        (f.column === table.timeColumn && f.op !== "is_null" && f.op !== "not_null") ||
        (f.column === "match_id" && ["eq", "in", "between", "gt", "gte"].includes(f.op)),
    );

  return (
    <Stack gap={5} className="@container">
      <Inline gap={4} align="end">
        <Field label="Table" className="w-full @md:w-64">
          <Select
            value={value.table}
            onValueChange={(name) => {
              const next = tables.find((t) => t.name === name);
              if (next) onValueChange(defaultSpec(next.name, next));
            }}
          >
            <SelectTrigger size="sm" className="w-full">
              <SelectValue placeholder="Choose a table" />
            </SelectTrigger>
            <SelectContent>
              {tables.map((t) => (
                <SelectItem key={t.name} value={t.name}>
                  <span className="font-mono">{t.name}</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field label="Result">
          <Segmented
            size="sm"
            width="hug"
            value={value.mode}
            onValueChange={(mode) => set({ mode, orderBy: undefined })}
          >
            <SegmentedItem value="aggregate">Grouped totals</SegmentedItem>
            <SegmentedItem value="rows">Raw rows</SegmentedItem>
          </Segmented>
        </Field>
      </Inline>

      {table?.comment && (
        <Text variant="caption" tone="muted">
          {table.comment}
        </Text>
      )}

      <Block title="Filters">
        {value.filters.map((filter, index) => (
          <FilterRow
            // oxlint-disable-next-line react/no-array-index-key -- rows are edited in place; their order is the identity
            key={index}
            columns={filterable}
            filter={filter}
            index={index}
            onFilterChange={(next) => set({ filters: replaceAt(value.filters, index, next) })}
            onRemove={() => set({ filters: removeAt(value.filters, index) })}
          />
        ))}
        {!windowed && (
          <Alert variant="warning">
            <TriangleAlert aria-hidden />
            <AlertTitle>No time window</AlertTitle>
            <AlertDescription>
              {table?.name} holds hundreds of millions of rows. Filter on {table?.timeColumn ?? "time"} or match_id, or
              the query will likely run out of time.
            </AlertDescription>
          </Alert>
        )}
        <Inline>
          <AddButton
            disabled={!table}
            onClick={() => {
              const first = filterable.find((c) => c.name === table?.timeColumn) ?? filterable[0];
              if (first) set({ filters: [...value.filters, newFilter(first)] });
            }}
          >
            Add filter
          </AddButton>
        </Inline>
      </Block>

      {value.mode === "aggregate" ? (
        <>
          <Block title="Group by">
            {value.groupBy.length === 0 && (
              <Text variant="caption" tone="muted">
                Nothing: one row over everything that matches.
              </Text>
            )}
            {value.groupBy.map((group, index) => (
              <GroupRow
                // oxlint-disable-next-line react/no-array-index-key -- rows are edited in place; their order is the identity
                key={index}
                columns={groupable}
                group={group}
                index={index}
                onGroupChange={(next) => set({ groupBy: replaceAt(value.groupBy, index, next), orderBy: undefined })}
                onRemove={() => set({ groupBy: removeAt(value.groupBy, index), orderBy: undefined })}
              />
            ))}
            {value.groupBy.length < MAX_GROUP_BY && (
              <Inline>
                <AddButton
                  disabled={!table}
                  onClick={() => {
                    const used = new Set(value.groupBy.map((g) => g.column));
                    const next =
                      groupable.find((c) => c.name === "hero_id" && !used.has(c.name)) ??
                      groupable.find((c) => !used.has(c.name) && c.type !== "quantitative");
                    if (next)
                      set({
                        groupBy: [
                          ...value.groupBy,
                          next.type === "temporal" ? { column: next.name, bucket: "day" } : { column: next.name },
                        ],
                        orderBy: undefined,
                      });
                  }}
                >
                  Add group
                </AddButton>
              </Inline>
            )}
          </Block>

          <Block title="Measures">
            {value.measures.map((measure, index) => (
              <MeasureRow
                // oxlint-disable-next-line react/no-array-index-key -- rows are edited in place; their order is the identity
                key={index}
                columns={columns}
                measure={measure}
                index={index}
                onMeasureChange={(next) =>
                  set({ measures: replaceAt(value.measures, index, next), orderBy: undefined })
                }
                onRemove={
                  value.measures.length > 1
                    ? () => set({ measures: removeAt(value.measures, index), orderBy: undefined })
                    : undefined
                }
              />
            ))}
            {value.measures.length < MAX_MEASURES && (
              <Inline>
                <AddButton
                  disabled={!table}
                  onClick={() => {
                    const won = columns.find((c) => c.name === "won" && c.type === "boolean");
                    const number = columns.find((c) => c.type === "quantitative");
                    const measure: Measure = won
                      ? { agg: "rate", column: won.name }
                      : number
                        ? { agg: "avg", column: number.name }
                        : { agg: "count" };
                    set({ measures: [...value.measures, measure], orderBy: undefined });
                  }}
                >
                  Add measure
                </AddButton>
              </Inline>
            )}
          </Block>
        </>
      ) : (
        <Block title="Columns">
          <FilteredSelectPopover<string>
            size="sm"
            aria-label="Columns to list"
            emptyLabel="Choose columns…"
            className="w-full @md:w-96"
            value={value.columns}
            onValueChange={(next) => set({ columns: next })}
          >
            {columns.map((column) => (
              <FilteredSelectOption key={column.name} value={column.name} textValue={column.name}>
                <span className="font-mono">{column.name}</span>
                <span className="text-xs text-muted-foreground">{columnTypeLabel(column)}</span>
              </FilteredSelectOption>
            ))}
          </FilteredSelectPopover>
        </Block>
      )}

      <Inline gap={4} align="end">
        <Field label="Sort by">
          <Inline gap={2} wrap="nowrap">
            <Select
              value={value.orderBy?.key ?? "__default"}
              onValueChange={(key) =>
                set({ orderBy: key === "__default" ? undefined : { key, dir: value.orderBy?.dir ?? "desc" } })
              }
            >
              <SelectTrigger size="sm" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="__default">Automatic</SelectItem>
                {outputs.map((c) => (
                  <SelectItem key={c.key} value={c.key}>
                    {c.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {value.orderBy && (
              <Segmented
                size="sm"
                width="hug"
                aria-label="Sort direction"
                value={value.orderBy.dir}
                onValueChange={(dir) => value.orderBy && set({ orderBy: { key: value.orderBy.key, dir } })}
              >
                <SegmentedItem value="desc">Descending</SegmentedItem>
                <SegmentedItem value="asc">Ascending</SegmentedItem>
              </Segmented>
            )}
          </Inline>
        </Field>
        <Field label="Row limit" htmlFor="data-explorer-limit">
          <Input
            id="data-explorer-limit"
            size="sm"
            type="number"
            min={1}
            max={MAX_LIMIT}
            inputMode="numeric"
            value={value.limit}
            onChange={(event) => {
              const limit = Math.floor(Number(event.target.value));
              if (limit > 0) set({ limit: Math.min(limit, MAX_LIMIT) });
            }}
            className="w-28"
          />
        </Field>
      </Inline>
    </Stack>
  );
}
