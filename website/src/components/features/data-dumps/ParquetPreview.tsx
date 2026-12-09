import { useQuery } from "@tanstack/react-query";
import { Download } from "lucide-react";

import { ResultGrid } from "~/components/patterns/data-table/ResultGrid";
import { ErrorState } from "~/components/patterns/states/ErrorState";
import { LoadingState } from "~/components/patterns/states/LoadingState";
import { Button } from "~/components/ui/button";
import { Heading, useNextHeadingLevel } from "~/components/ui/heading";
import { Inline, Stack } from "~/components/ui/stack";
import { Text } from "~/components/ui/text";
import { downloadCsv } from "~/lib/download-csv";
import { initDuckDb, readParquetExpr, runDuckDbQuery } from "~/lib/duckdb-client";

import { deriveCsvFilename, formatCell, toCsv } from "./utils";

export function ParquetPreview({ urls }: { urls: string | string[] }) {
  const list = Array.isArray(urls) ? urls : [urls];
  const headingLevel = useNextHeadingLevel();
  const cacheKey = list.join("|");
  const { data, isPending, isError, error, isFetching, refetch } = useQuery({
    queryKey: ["parquet-preview", cacheKey],
    queryFn: async () => {
      const handle = await initDuckDb();
      return runDuckDbQuery(handle, `SELECT * FROM ${readParquetExpr(list)} LIMIT 10`);
    },
    staleTime: Infinity,
    gcTime: Infinity,
    retry: false,
  });

  if (isPending) {
    return (
      <LoadingState
        size="sm"
        text="Loading sample rows…"
        label="sample rows"
        className="justify-start px-2 py-3 text-xs"
      />
    );
  }
  if (isError) {
    return (
      <ErrorState
        title="Failed to load preview"
        description={
          error instanceof Error && <span className="font-mono text-xs whitespace-pre-wrap">{error.message}</span>
        }
        retrying={isFetching}
        onRetry={() => void refetch()}
      />
    );
  }

  const handleCsv = () => {
    downloadCsv(deriveCsvFilename(list), toCsv(data.columns, data.rows));
  };

  return (
    <Stack gap={2}>
      <Inline justify="between" wrap="nowrap">
        <Heading as={headingLevel} size="sm">
          Sample · first {data.rows.length} row{data.rows.length === 1 ? "" : "s"}
        </Heading>
        <Inline wrap="nowrap">
          <Text variant="caption" tone="muted" numeric="tabular">
            {data.columns.length} columns
          </Text>
          <Button
            type="button"
            variant="ghost"
            size="xs"
            onClick={handleCsv}
            disabled={data.rows.length === 0}
            title="Download visible rows as CSV"
          >
            <Download />
            CSV
          </Button>
        </Inline>
      </Inline>
      <ResultGrid
        columns={data.columns}
        rows={data.rows}
        formatCell={(v, j) => formatCell(v, data.columns[j]?.cell)}
        label="Sample rows"
      />
    </Stack>
  );
}
