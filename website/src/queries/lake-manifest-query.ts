import { queryOptions } from "@tanstack/react-query";

import type { Manifest } from "~/components/features/data-dumps/types";
import { MANIFEST_URL } from "~/components/features/data-dumps/utils";

import { queryKeys } from "./query-keys";

async function fetchManifest(): Promise<Manifest> {
  const res = await fetch(MANIFEST_URL, { cache: "no-cache" });
  if (!res.ok) throw new Error(`Failed to load manifest: ${res.status}`);
  return res.json();
}

/** The public data lake's manifest: its tables, their columns and files, and its views. */
export const lakeManifestQueryOptions = queryOptions({
  queryKey: queryKeys.lake.manifest(),
  queryFn: fetchManifest,
  staleTime: 60_000,
});
