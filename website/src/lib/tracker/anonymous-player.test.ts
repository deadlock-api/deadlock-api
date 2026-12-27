import assert from "node:assert/strict";
import { test } from "node:test";

import { isAnonymousPlayer, matchAccountId } from "./anonymous-player";

test("anonymous players of one match stay apart, and apart from every account", () => {
  const ids = [
    { account_id: 0, player_slot: 5 },
    { account_id: 0, player_slot: 6 },
    { account_id: 42, player_slot: 7 },
  ].map(matchAccountId);
  assert.deepEqual(ids, [-5, -6, 42]);
  assert.deepEqual(ids.map(isAnonymousPlayer), [true, true, false]);
});
