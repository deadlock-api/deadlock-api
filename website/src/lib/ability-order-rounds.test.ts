import assert from "node:assert/strict";
import { test } from "node:test";

import { BRAWL_ROUND_POINTS, brawlRoundOf } from "./ability-order-utils";

test("Street Brawl's points cover four maxed abilities", () => {
  assert.equal(
    BRAWL_ROUND_POINTS.reduce((sum, points) => sum + points, 0),
    4 * (1 + 2 + 5),
  );
});

test("an upgrade belongs to the round whose points pay for it", () => {
  const rounds = [1, 6, 7, 12, 13, 17, 18, 22, 23, 27, 32].map(brawlRoundOf);
  assert.deepEqual(rounds, [1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 5]);
});
