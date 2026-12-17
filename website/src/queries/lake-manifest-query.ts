import { queryOptions } from "@tanstack/react-query";

import { type Manifest, isLakeComplete } from "~/components/features/data-dumps/types";
import { LAKES } from "~/components/features/data-dumps/utils";

import { queryKeys } from "./query-keys";

async function fetchJson(url: string): Promise<Manifest> {
  const res = await fetch(url, { cache: "no-cache" });
  if (!res.ok) throw new Error(`Failed to load manifest: ${res.status}`);
  return res.json();
}

/** The Vortex lake (v2) once it holds every table, else the Parquet lake (v1) it replaces. */
async function fetchManifest(): Promise<Manifest> {
  const vortex = await fetchJson(LAKES.vortex.manifestUrl).catch(() => null);
  if (vortex && isLakeComplete(vortex)) return vortex;
  return fetchJson(LAKES.parquet.manifestUrl);
}

/** The public data lake's manifest: its tables, their columns and files, and its views. */
export const lakeManifestQueryOptions = queryOptions({
  queryKey: queryKeys.lake.manifest(),
  queryFn: fetchManifest,
  staleTime: 60_000,
});
