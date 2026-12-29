import type { Upgrade } from "deadlock_api_client";

/** An item the shop sells today: shopable, not disabled, and with a shop image to show it by. */
export function isShopableItem(item: Pick<Upgrade, "shopable" | "disabled" | "shop_image_webp">): boolean {
  return Boolean(item.shopable && !item.disabled && item.shop_image_webp);
}

/**
 * An item of a limited-time event (Christmas), sold only while it runs. The game files carry no flag for them; their
 * icons all live in the `items/seasonal/<event>/` folder.
 */
export function isEventItem(item: Pick<Upgrade, "shop_image_webp">): boolean {
  return item.shop_image_webp?.includes("/items/seasonal/") ?? false;
}
