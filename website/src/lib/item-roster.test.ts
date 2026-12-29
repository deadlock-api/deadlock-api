import assert from "node:assert/strict";
import { test } from "node:test";

import { isEventItem } from "./item-roster";

const IMAGES = "https://assets-bucket.deadlock-api.com/assets-api-res/images/items";

test("isEventItem recognizes event items by their icon's folder", () => {
  assert.equal(isEventItem({ shop_image_webp: `${IMAGES}/seasonal/christmas/snow_day.webp` }), true);
  assert.equal(isEventItem({ shop_image_webp: `${IMAGES}/spirit/extra_charge.webp` }), false);
  assert.equal(isEventItem({ shop_image_webp: null }), false);
  assert.equal(isEventItem({}), false);
});
