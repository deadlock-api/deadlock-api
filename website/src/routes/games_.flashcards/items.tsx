import { useQuery } from "@tanstack/react-query";
import { createFileRoute } from "@tanstack/react-router";
import { useMemo } from "react";

import { ExcludeEventItemsToggle } from "~/components/features/flashcards/FlashcardChrome";
import {
  FlashcardGame,
  FlashcardOptions,
  FlashcardPrompt,
  useFlashcardEntry,
} from "~/components/features/flashcards/FlashcardGame";
import { useEventItemFilter } from "~/components/features/flashcards/use-event-item-filter";
import { pageTitle, seo } from "~/lib/seo";
import { filterShopableItems, itemUpgradesQueryOptions, type SlimUpgrade } from "~/queries/asset-queries";

export const Route = createFileRoute("/games_/flashcards/items")({
  component: ItemFlashcards,
  head: () =>
    seo({
      title: pageTitle("Item Flashcards - Learn Items by Icon"),
      description: "Memorize Deadlock shop items by their icon. Multiple-choice flashcard drill with instant feedback.",
      path: "/games/flashcards/items",
    }),
});

function itemIconSrc(item: SlimUpgrade): string {
  return item.shop_image_webp ?? "";
}

function PromptIcon() {
  const entry = useFlashcardEntry<SlimUpgrade>();
  return <img src={itemIconSrc(entry)} alt="Mystery item" className="size-full object-contain" draggable={false} />;
}

function ItemFlashcards() {
  const { data: items, isLoading, isError, isFetching, refetch } = useQuery(itemUpgradesQueryOptions);

  const shopable = useMemo(() => (items ? filterShopableItems(items) : []), [items]);
  const { filtered: pool, hasEventItems, excludeEventItems, setExcludeEventItems } = useEventItemFilter(shopable);

  return (
    <FlashcardGame
      title="Item Flashcards"
      subtitle="Identify the shop item from its icon. Pick the correct name."
      pool={pool}
      reshuffleKey={String(excludeEventItems)}
      controls={
        hasEventItems && <ExcludeEventItemsToggle checked={excludeEventItems} onCheckedChange={setExcludeEventItems} />
      }
      isLoading={isLoading}
      isError={isError}
      onRetry={() => void refetch()}
      retrying={isFetching}
      deck="items"
      masteredLabel="All items mastered"
    >
      <FlashcardPrompt>
        <PromptIcon />
      </FlashcardPrompt>
      <FlashcardOptions />
    </FlashcardGame>
  );
}
