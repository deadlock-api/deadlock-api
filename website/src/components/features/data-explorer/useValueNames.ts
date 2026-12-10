import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";

import { heroesQueryOptions, itemUpgradesQueryOptions } from "~/queries/asset-queries";

import { nameKind, type ValueNames } from "./format";
import type { ResultColumn } from "./profile";

/** Hero and item names for the id columns of a result; each list loads only when a column needs it. */
export function useValueNames(columns: readonly ResultColumn[]): ValueNames {
  const needs = new Set(columns.map(nameKind));
  const heroes = useQuery({ ...heroesQueryOptions, enabled: needs.has("heroes") });
  const items = useQuery({ ...itemUpgradesQueryOptions, enabled: needs.has("items") });
  return useMemo(
    () => ({
      heroes: new Map((heroes.data ?? []).map((h) => [h.id, h.name])),
      items: new Map((items.data ?? []).map((i) => [i.id, i.name])),
    }),
    [heroes.data, items.data],
  );
}
