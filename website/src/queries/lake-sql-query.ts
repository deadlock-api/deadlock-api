import { queryOptions } from "@tanstack/react-query";
import { isAxiosError } from "axios";

import { api } from "~/lib/api";
import { API_ORIGIN } from "~/lib/constants";

import { queryKeys } from "./query-keys";

/** The rows of a `/v1/sql` query, and whether the API cut them off at its row cap. */
export interface LakeSqlResult {
  rows: Record<string, unknown>[];
  truncated: boolean;
  /** When the answer arrived, for "ran 2 minutes ago". */
  receivedAt: number;
}

/** A failed `/v1/sql` query: the API's status and message (DuckDB's own for a bad query), and when to retry. */
export class LakeSqlError extends Error {
  status: number | null;
  retryAfterMs: number | null;
  constructor(status: number | null, message: string, retryAfterMs: number | null) {
    super(message);
    this.name = "LakeSqlError";
    this.status = status;
    this.retryAfterMs = retryAfterMs;
  }
}

/** The server cancels a query after 45 s; the request waits a little longer so that answer arrives. */
const SQL_TIMEOUT_MS = 55_000;

function toLakeSqlError(error: unknown): LakeSqlError {
  if (!isAxiosError(error)) return new LakeSqlError(null, error instanceof Error ? error.message : String(error), null);
  if (!error.response) {
    const timedOut = error.code === "ECONNABORTED" || error.code === "ETIMEDOUT";
    return new LakeSqlError(timedOut ? 504 : null, timedOut ? "The query timed out" : error.message, null);
  }
  const { status, data, headers } = error.response;
  const body = data as unknown;
  const message =
    typeof body === "string" && body.trim()
      ? body.trim()
      : typeof body === "object" && body !== null
        ? [(body as Record<string, unknown>).message, (body as Record<string, unknown>).error].find(
            (v): v is string => typeof v === "string",
          )
        : undefined;
  const seconds = Number((headers as Record<string, unknown>)["retry-after"]);
  return new LakeSqlError(
    status,
    message ?? `HTTP ${status}`,
    Number.isFinite(seconds) && seconds >= 0 ? seconds * 1000 : null,
  );
}

async function runLakeSql(query: string, signal: AbortSignal): Promise<LakeSqlResult> {
  try {
    // The plain client, not the SDK's `SQLApi.sql`, which the SDK marks deprecated along with the endpoint.
    const response = await api.client.get<unknown>(`${API_ORIGIN}/v1/sql`, {
      params: { query, format: "json" },
      timeout: SQL_TIMEOUT_MS,
      signal,
    });
    const data = response.data;
    const rows = typeof data === "string" ? (JSON.parse(data) as unknown) : data;
    if (!Array.isArray(rows)) throw new LakeSqlError(null, "The API answered with something other than rows", null);
    return {
      rows: rows as Record<string, unknown>[],
      truncated: String(response.headers["x-truncated"]) === "true",
      receivedAt: Date.now(),
    };
  } catch (error) {
    throw error instanceof LakeSqlError ? error : toLakeSqlError(error);
  }
}

/**
 * One query of the data explorer, by its exact text. It runs only when asked (the API allows 2 a minute per visitor),
 * is never retried on its own, and an identical query within a few minutes is answered from the cache.
 */
export function lakeSqlQueryOptions(query: string | null) {
  return queryOptions({
    queryKey: queryKeys.lake.sql(query ?? ""),
    queryFn: ({ signal }) => runLakeSql(query ?? "", signal),
    enabled: !!query,
    retry: false,
    staleTime: 2 * 60_000,
    gcTime: 10 * 60_000,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  });
}
