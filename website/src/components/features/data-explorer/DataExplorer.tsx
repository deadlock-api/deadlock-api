import { sql as sqlLanguage } from "@codemirror/lang-sql";
import { useQuery } from "@tanstack/react-query";
import { ClientOnly } from "@tanstack/react-router";
import { ChevronRight, Code, ListFilter, Play } from "lucide-react";
import { parseAsJson, parseAsString, useQueryState } from "nuqs";
import { useEffect, useMemo, useState } from "react";

import { CodeEditor } from "~/components/patterns/code/CodeEditor";
import { HighlightedCode } from "~/components/patterns/code/HighlightedCode";
import { Panel, PanelBody, PanelFooter, PanelHeader } from "~/components/patterns/panel/Panel";
import { EmptyState } from "~/components/patterns/states/EmptyState";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "~/components/ui/alert-dialog";
import { Button } from "~/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "~/components/ui/collapsible";
import { Spinner } from "~/components/ui/spinner";
import { Inline, Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import { lakeManifestQueryOptions } from "~/queries/lake-manifest-query";
import { LakeSqlError, lakeSqlQueryOptions } from "~/queries/lake-sql-query";

import { compileSpec, type KnownColumn } from "./compile";
import { QueryBuilder } from "./QueryBuilder";
import { ResultView, type VizOverride } from "./ResultView";
import { type ExplorerTable, explorerTables } from "./schema";
import { defaultSpec, parseSpec, type QuerySpec } from "./spec";

const DEFAULT_TABLE = "match_player";

function parseViz(value: unknown): VizOverride | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  return value;
}

/** A new query of the default table, or of the first one. */
function startingSpec(tables: readonly ExplorerTable[]): QuerySpec | null {
  const table = tables.find((t) => t.name === DEFAULT_TABLE) ?? tables[0];
  return table ? defaultSpec(table.name, table) : null;
}

/** The message for a failed query, by what went wrong. */
function errorCopy(error: unknown): { title: string; description: string } {
  if (!(error instanceof LakeSqlError)) return { title: "The query failed", description: String(error) };
  switch (error.status) {
    case 400:
      return { title: "The query has an error", description: error.message };
    case 403:
      return { title: "Custom queries are switched off", description: "The API does not accept queries right now." };
    case 429:
      return {
        title: "Too many queries",
        description: "The API runs 2 queries a minute and 20 an hour per visitor. Run again when the wait is over.",
      };
    case 503:
      return { title: "The query service is busy", description: "Every query slot is taken; try again in a moment." };
    case 504:
      return {
        title: "The query ran out of time",
        description:
          "Queries stop after 45 seconds. Narrow the time window (start_time) or filter on match_id, select fewer columns, and prefer match_player over match_player_latest.",
      };
    default:
      return { title: "The query failed", description: error.message };
  }
}

/** Seconds left until `until` (epoch ms), ticking each second while above zero. */
function useCountdown(until: number | null): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (until === null) return;
    const id = window.setInterval(() => {
      const t = Date.now();
      setNow(t);
      if (t >= until) window.clearInterval(id);
    }, 1000);
    return () => window.clearInterval(id);
  }, [until]);
  return until === null ? 0 : Math.max(0, Math.ceil((until - now) / 1000));
}

/**
 * The data explorer: build a query from forms or write it in SQL, run it on the data lake through `/v1/sql`, and read
 * the result as the chart that fits it. The submitted query and the chosen view live in the URL, so a link shows the
 * same result.
 */
export function DataExplorer() {
  const manifest = useQuery(lakeManifestQueryOptions);
  const tables = useMemo(() => (manifest.data ? explorerTables(manifest.data) : []), [manifest.data]);

  const [submittedSpec, setSubmittedSpec] = useQueryState("spec", parseAsJson(parseSpec));
  const [submittedSql, setSubmittedSql] = useQueryState("sql", parseAsString);
  const [viz, setViz] = useQueryState("viz", parseAsJson(parseViz).withOptions({ history: "replace" }));

  const [mode, setMode] = useState<"builder" | "sql">(() => (submittedSql ? "sql" : "builder"));
  const [draft, setDraft] = useState<QuerySpec | null>(submittedSpec);
  const [draftSql, setDraftSql] = useState(submittedSql ?? "");
  const [confirmBack, setConfirmBack] = useState(false);

  const spec = draft ?? startingSpec(tables);
  const table = spec ? tables.find((t) => t.name === spec.table) : undefined;
  const compiled = spec && table ? compileSpec(spec, table) : null;

  // What runs: the SQL in the URL, or the builder query in the URL compiled against the current manifest.
  const submitted: { sql: string; known?: KnownColumn[] } | null = useMemo(() => {
    if (submittedSql) return { sql: submittedSql };
    if (!submittedSpec) return null;
    const t = tables.find((x) => x.name === submittedSpec.table);
    const c = t ? compileSpec(submittedSpec, t) : null;
    return c?.ok ? { sql: c.sql, known: c.columns } : null;
  }, [submittedSql, submittedSpec, tables]);

  const result = useQuery(lakeSqlQueryOptions(submitted?.sql ?? null));
  const error = result.error;
  const blockedUntil =
    error instanceof LakeSqlError && error.status === 429
      ? result.errorUpdatedAt + (error.retryAfterMs ?? 60_000)
      : null;
  const wait = useCountdown(blockedUntil);

  const run = () => {
    void setViz(null);
    if (mode === "sql") {
      const text = draftSql.trim();
      if (!text) return;
      void setSubmittedSpec(null);
      void setSubmittedSql(text);
      if (text === submittedSql) void result.refetch();
    } else if (spec && compiled?.ok) {
      void setSubmittedSql(null);
      void setSubmittedSpec(spec);
      if (compiled.sql === submitted?.sql) void result.refetch();
    }
  };

  const schema = useMemo(() => Object.fromEntries(tables.map((t) => [t.name, t.columns.map((c) => c.name)])), [tables]);
  const extensions = useMemo(() => [sqlLanguage({ schema, upperCaseKeywords: true })], [schema]);

  const canRun = wait === 0 && !result.isFetching && (mode === "sql" ? draftSql.trim() !== "" : !!compiled?.ok);
  const builderSql = compiled?.ok ? compiled.sql : "";

  if (manifest.isPending) return <LoadingState text="Loading the data lake's tables…" label="tables" />;
  if (manifest.isError)
    return (
      <ErrorState
        title="Failed to load the data lake manifest"
        description={manifest.error instanceof Error ? manifest.error.message : undefined}
        retrying={manifest.isFetching}
        onRetry={() => void manifest.refetch()}
      />
    );

  return (
    <Stack gap={6}>
      <Panel>
        <PanelHeader title="Query" size="sm">
          <div className="ms-auto flex flex-wrap items-center gap-2">
            {mode === "builder" ? (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => {
                  setDraftSql(builderSql);
                  setMode("sql");
                }}
              >
                <Code />
                Edit as SQL
              </Button>
            ) : (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => (draftSql.trim() === builderSql.trim() ? setMode("builder") : setConfirmBack(true))}
              >
                <ListFilter />
                Back to the builder
              </Button>
            )}
          </div>
        </PanelHeader>
        <PanelBody>
          {mode === "builder" ? (
            spec ? (
              <Stack gap={5}>
                <QueryBuilder tables={tables} value={spec} onValueChange={setDraft} />
                {compiled && !compiled.ok && (
                  <Text variant="caption" tone="destructive">
                    {compiled.error}
                  </Text>
                )}
                {compiled?.ok && (
                  <Collapsible>
                    <CollapsibleTrigger asChild>
                      <Button type="button" variant="ghost" size="sm" className="group w-fit">
                        <ChevronRight data-icon="inline-start" className="group-data-[state=open]:rotate-90" />
                        SQL
                      </Button>
                    </CollapsibleTrigger>
                    <CollapsibleContent className="pt-2">
                      <HighlightedCode code={compiled.sql} language="sql" actions="copy" copyLabel="Copy SQL" />
                    </CollapsibleContent>
                  </Collapsible>
                )}
              </Stack>
            ) : (
              <EmptyState variant="plain" title="No tables" description="The data lake lists no ready table yet." />
            )
          ) : (
            <Stack gap={2}>
              <ClientOnly fallback={<LoadingState size="sm" text="Loading the editor…" label="SQL editor" />}>
                <CodeEditor
                  aria-label="SQL query"
                  value={draftSql}
                  onValueChange={setDraftSql}
                  extensions={extensions}
                  className="h-64"
                />
              </ClientOnly>
              <Text variant="caption" tone="muted">
                DuckDB SQL over the lake's views: {tables.map((t) => t.name).join(", ")}. One read-only statement;
                filter match_player on start_time or match_id.
              </Text>
            </Stack>
          )}
        </PanelBody>
        <PanelFooter>
          <Inline gap={3}>
            <Button type="button" size="sm" onClick={run} disabled={!canRun}>
              {result.isFetching ? <Spinner size="sm" label="Running" /> : <Play />}
              {result.isFetching ? "Running…" : wait > 0 ? `Run (wait ${wait}s)` : "Run"}
            </Button>
            <Text variant="caption" tone="muted">
              Runs on the public data lake, up to 45 seconds. 2 queries a minute.
            </Text>
          </Inline>
        </PanelFooter>
      </Panel>

      <Panel aria-label="Result">
        <PanelHeader title="Result" size="sm" />
        <PanelBody>
          {!submitted ? (
            <EmptyState
              variant="plain"
              title="Nothing run yet"
              description="Build a query above and press Run; the result shows here as a chart and a table."
            />
          ) : result.isPending ? (
            <LoadingState text="Running the query…" label="query result" />
          ) : result.isError ? (
            <ErrorState
              {...errorCopy(error)}
              variant="inline"
              retrying={result.isFetching}
              onRetry={wait > 0 ? undefined : () => void result.refetch()}
            />
          ) : (
            <ResultView
              rows={result.data.rows}
              known={submitted.known}
              truncated={result.data.truncated}
              viz={viz}
              onVizChange={(next) => void setViz(next)}
            />
          )}
        </PanelBody>
      </Panel>

      <AlertDialog open={confirmBack} onOpenChange={setConfirmBack}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Discard the SQL edits?</AlertDialogTitle>
            <AlertDialogDescription>
              The builder cannot read hand-written SQL. Going back drops your edits and shows the builder's query.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Keep editing</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                setDraftSql(builderSql);
                setMode("builder");
              }}
            >
              Discard edits
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Stack>
  );
}
