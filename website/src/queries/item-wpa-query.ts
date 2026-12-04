import { queryOptions } from "@tanstack/react-query";
import type { AnalyticsApiItemWpaStatsRequest } from "deadlock_api_client";

import { CACHE_DURATIONS } from "~/constants/cache";
import { api } from "~/lib/api";

import { queryKeys } from "./query-keys";

export function itemWpaStatsQueryOptions(request: AnalyticsApiItemWpaStatsRequest) {
  return queryOptions({
    queryKey: queryKeys.analytics.itemWpaStats(request),
    queryFn: async () => {
      const response = await api.analytics_api.itemWpaStats(request);
      return response.data;
    },
    staleTime: CACHE_DURATIONS.ONE_HOUR,
  });
}
