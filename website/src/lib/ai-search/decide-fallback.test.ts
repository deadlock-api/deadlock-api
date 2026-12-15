import assert from "node:assert/strict";
import { test } from "node:test";

import {
  CLEF_FROM,
  CLEF_MIN_PAGE_PROBABILITY,
  decide,
  decideRequestBody,
  decideWithFallback,
  MERCURY_MIN_PAGE_PROBABILITY,
} from "./decide";

const body = decideRequestBody("haze build", { heroes: ["Haze"], enemies: [], items: [] }, ["Phantom"]);
const answers = { page: { choice: "build_flow", probabilities: { build_flow: 0.9 } } };

/** A fetch that answers each provider's URL with the given status, and records what it was sent. */
function fakeFetch(statuses: Record<string, number | "throw">) {
  const calls: { host: string; model: string }[] = [];
  // `requestDecision` passes the URL as a string and the body as JSON text.
  const fetcher = (async (url: string, init: { body: string }) => {
    const host = new URL(url).host;
    calls.push({ host, model: (JSON.parse(init.body) as { model: string }).model });
    const status = statuses[host];
    if (status === "throw") throw new Error("timeout");
    return new Response(status === 200 ? JSON.stringify({ answers }) : "nope", { status });
  }) as unknown as typeof fetch;
  return { fetcher, calls };
}

const keys = { INCEPTION_API_KEY: "a", OPENROUTER_API_KEY: "b" };

async function run(statuses: Record<string, number | "throw">, withKeys: Record<string, string | undefined> = keys) {
  const { fetcher, calls } = fakeFetch(statuses);
  const failures: string[] = [];
  const got = await decideWithFallback(body, withKeys, {
    timeoutMs: 1000,
    fetcher,
    onFailure: (provider, why) => failures.push(`${provider}: ${why}`),
  });
  return { got, calls, failures };
}

test("Inception answers, and OpenRouter is not asked", async () => {
  const { got, calls, failures } = await run({ "api.inceptionlabs.ai": 200, "openrouter.ai": 200 });
  assert.deepEqual(got, answers);
  assert.deepEqual(calls, [{ host: "api.inceptionlabs.ai", model: "mercury-decide" }]);
  assert.deepEqual(failures, []);
});

test("an empty Inception balance falls back to OpenRouter's free model", async () => {
  const { got, calls, failures } = await run({ "api.inceptionlabs.ai": 402, "openrouter.ai": 200 });
  assert.deepEqual(got, answers);
  assert.deepEqual(
    calls.map((c) => c.model),
    ["mercury-decide", "inception/mercury-decide:free"],
  );
  assert.match(failures[0], /^Inception: answered 402/);
});

test("a missing key or a request that never answers moves on too", async () => {
  const missing = await run({ "openrouter.ai": 200 }, { OPENROUTER_API_KEY: "b" });
  assert.deepEqual(missing.got, answers);
  assert.match(missing.failures[0], /INCEPTION_API_KEY is not set/);
  const timedOut = await run({ "api.inceptionlabs.ai": "throw", "openrouter.ai": 200 });
  assert.deepEqual(timedOut.got, answers);
});

test("when every provider fails there is no answer", async () => {
  const { got, failures } = await run({ "api.inceptionlabs.ai": 503, "openrouter.ai": 429 });
  assert.equal(got, undefined);
  assert.equal(failures.length, 2);
});

const before = CLEF_FROM - 1;

function fakeAi(answer: Promise<unknown>) {
  const calls: { model: string; input: { model: string } }[] = [];
  const ai = {
    run: (model: string, input: unknown) => {
      calls.push({ model, input: input as { model: string } });
      return answer;
    },
  };
  return { ai, calls };
}

async function decideAt(now: number, { ai, fetcher }: { ai?: ReturnType<typeof fakeAi>["ai"]; fetcher: typeof fetch }) {
  const failures: string[] = [];
  const vars = { ...keys, CLOUDFLARE_AI_ACCOUNT_ID: "acct", CLOUDFLARE_AI_TOKEN: "t" };
  const got = await decide(
    body,
    { ai, vars },
    { now, timeoutMs: 1000, fetcher, onFailure: (p, why) => failures.push(`${p}: ${why}`) },
  );
  return { got, failures };
}

test("before the switch Mercury answers, with its own page threshold", async () => {
  const { fetcher } = fakeFetch({ "api.inceptionlabs.ai": 200 });
  const { ai, calls } = fakeAi(Promise.resolve({ answers }));
  const { got } = await decideAt(before, { ai, fetcher });
  assert.deepEqual(got, { answers, minPageProbability: MERCURY_MIN_PAGE_PROBABILITY });
  assert.equal(calls.length, 0);
});

test("from the switch Clef 2 answers through the binding, and Mercury is not asked", async () => {
  const { fetcher, calls: fetches } = fakeFetch({ "api.inceptionlabs.ai": 200 });
  const { ai, calls } = fakeAi(Promise.resolve({ answers }));
  const { got } = await decideAt(CLEF_FROM, { ai, fetcher });
  assert.deepEqual(got, { answers, minPageProbability: CLEF_MIN_PAGE_PROBABILITY });
  assert.deepEqual(
    calls.map((c) => [c.model, c.input.model]),
    [["@cf/cloudflare/clef-2", "clef-2"]],
  );
  assert.equal(fetches.length, 0);
});

test("without a binding Clef 2 answers through the REST API", async () => {
  const urls: string[] = [];
  const fetcher = (async (url: string) => {
    urls.push(url);
    return Response.json({ result: { answers }, success: true });
  }) as unknown as typeof fetch;
  const { got } = await decideAt(CLEF_FROM, { fetcher });
  assert.deepEqual(got?.answers, answers);
  assert.deepEqual(urls, ["https://api.cloudflare.com/client/v4/accounts/acct/ai/run/@cf/cloudflare/clef-2"]);
});

test("a failing Clef 2 is no answer, and says why", async () => {
  const { fetcher } = fakeFetch({});
  const { ai } = fakeAi(Promise.reject(new Error("3036: daily free allocation used")));
  const { got, failures } = await decideAt(CLEF_FROM, { ai, fetcher });
  assert.equal(got, undefined);
  assert.match(failures[0], /^Clef: Error: 3036/);
});
