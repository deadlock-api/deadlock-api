import assert from "node:assert/strict";
import { test } from "node:test";

import { sharedUntilRejected } from "./duckdb-client";

test("sharedUntilRejected shares one pending attempt between concurrent callers", async () => {
  let calls = 0;
  let resolve!: (value: number) => void;
  const get = sharedUntilRejected(() => {
    calls += 1;
    return new Promise<number>((r) => {
      resolve = r;
    });
  });
  const first = get();
  const second = get();
  assert.equal(first, second);
  resolve(42);
  assert.equal(await first, 42);
  assert.equal(await get(), 42);
  assert.equal(calls, 1);
});

test("sharedUntilRejected retries after a rejection", async () => {
  let calls = 0;
  const get = sharedUntilRejected(async () => {
    calls += 1;
    if (calls === 1) throw new Error("init failed");
    return "ready";
  });
  const first = get();
  const concurrent = get();
  assert.equal(first, concurrent);
  await assert.rejects(first, /init failed/);
  assert.equal(await get(), "ready");
  assert.equal(await get(), "ready");
  assert.equal(calls, 2);
});
