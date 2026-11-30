import { test } from "node:test";
import assert from "node:assert/strict";
import { createLiveTokenSample, createLiveTokenRateStore, liveTokenValue, formatLiveTokenRate } from "../src/lib/liveTokenRate.ts";

const sampledAt = 1_800_000_000_000;
const buckets = [
  { timestampMs: sampledAt - 9_000, totalTokens: 1_200 },
  { timestampMs: sampledAt - 1_000, totalTokens: 2_000 },
  { timestampMs: sampledAt - 86_400_000, totalTokens: 1_000_000 },
  { timestampMs: sampledAt - 10_000, totalTokens: 1_000_000 },
  { timestampMs: sampledAt + 20_000, totalTokens: 1_000_000 },
];
const generationBuckets = [
  { timestampMs: sampledAt - 2_000, totalTokens: 300 },
  { timestampMs: sampledAt - 1_000, totalTokens: 400 },
];

function harness(read = async () => createLiveTokenSample(buckets, sampledAt)) {
  let now = sampledAt;
  let visible = true;
  let interval = null;
  let usage = null;
  let show = null;
  let reads = 0;
  const store = createLiveTokenRateStore({
    read: () => { reads++; return read(); },
    now: () => now,
    isVisible: () => visible,
    everySecond: (callback) => { interval = callback; return () => { interval = null; }; },
    onUsage: (callback) => { usage = callback; return () => { usage = null; }; },
    onShow: (callback) => { show = callback; return () => { show = null; }; },
  });
  return {
    store,
    reads: () => reads,
    hasTimer: () => interval !== null,
    advance: (milliseconds) => { now += milliseconds; interval?.(); },
    usage: () => usage?.(),
    visible: (next) => { visible = next; show?.(); },
    setNow: (next) => { now = next; },
  };
}

const settle = async () => { await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); };

test("live token event-time window is open-left, closed-right and expires 320 to 200 to zero", () => {
  const sample = createLiveTokenSample(buckets, sampledAt, generationBuckets);
  assert.equal(sample.windowMs, 10_000);
  assert.equal(sample.buckets.length, 2);
  assert.equal(liveTokenValue(sample, sampledAt).tokensPerSecond, 320);
  assert.equal(liveTokenValue(sample, sampledAt).generationTokensPerSecond, 350);
  assert.equal(liveTokenValue(sample, sampledAt + 2_000).generationTokensPerSecond, 0);
  assert.equal(liveTokenValue(sample, sampledAt + 1_000).tokensPerSecond, 200);
  assert.equal(liveTokenValue(sample, sampledAt + 9_000).tokensPerSecond, 0);
  const parallel = createLiveTokenSample([...buckets, { timestampMs: sampledAt - 1_000, totalTokens: 3 }], sampledAt);
  assert.equal(parallel.buckets.length, 2);
  assert.equal(liveTokenValue(parallel, sampledAt).tokensPerSecond, 320.3);
  const sparse = createLiveTokenSample([{ timestampMs: sampledAt, totalTokens: 1 }], sampledAt, [{ timestampMs: sampledAt, totalTokens: 1 }]);
  assert.equal(liveTokenValue(sparse, sampledAt).totalTokens, 1);
  assert.equal(liveTokenValue(sparse, sampledAt).generationTotalTokens, 1);
  assert.equal(formatLiveTokenRate(liveTokenValue(sparse, sampledAt).tokensPerSecond), "0.1");
  assert.equal(liveTokenValue(createLiveTokenSample([], sampledAt), sampledAt).tokensPerSecond, 0);
});

test("shared subscribers expire locally without reads, pause timers hidden, and resample on show", async () => {
  const fixture = harness();
  assert.equal(fixture.store.getSnapshot().status, "loading");
  const stopFirst = fixture.store.subscribe(() => {});
  const stopSecond = fixture.store.subscribe(() => {});
  await settle();
  assert.equal(fixture.reads(), 1);
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 320);
  fixture.advance(1_000);
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 200);
  for (let seconds = 0; seconds < 8; seconds++) fixture.advance(1_000);
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 0);
  assert.equal(fixture.reads(), 1);
  fixture.visible(false);
  assert.equal(fixture.hasTimer(), false);
  fixture.usage();
  fixture.advance(60_000);
  assert.equal(fixture.reads(), 1);
  fixture.visible(true);
  await settle();
  assert.equal(fixture.reads(), 2);
  assert.equal(fixture.hasTimer(), true);
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 0);
  stopFirst();
  assert.equal(fixture.hasTimer(), true);
  stopSecond();
  assert.equal(fixture.hasTimer(), false);
});

test("failures and invalid samples are unavailable rather than idle and recover on update", async () => {
  let fail = true;
  const fixture = harness(async () => {
    if (fail) throw new Error("database unavailable");
    return createLiveTokenSample([], sampledAt);
  });
  const stop = fixture.store.subscribe(() => {});
  await settle();
  assert.equal(fixture.store.getSnapshot().status, "error");
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, null);
  fixture.advance(1_000);
  assert.equal(fixture.store.getSnapshot().status, "error");
  fail = false;
  fixture.usage();
  await settle();
  assert.equal(fixture.store.getSnapshot().status, "ready");
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 0);
  stop();
  const invalid = harness(async () => ({ sampledAtMs: sampledAt, windowMs: 0, buckets: [] }));
  const stopInvalid = invalid.store.subscribe(() => {});
  await settle();
  assert.equal(invalid.store.getSnapshot().status, "error");
  stopInvalid();
  const invalidGenerationWindow = harness(async () => ({
    ...createLiveTokenSample([], sampledAt),
    generationWindowMs: Number.NaN,
  }));
  const stopInvalidGenerationWindow = invalidGenerationWindow.store.subscribe(() => {});
  await settle();
  assert.equal(invalidGenerationWindow.store.getSnapshot().status, "error");
  stopInvalidGenerationWindow();
});

test("inflight update queues a fresh sample and late arrivals cannot extend record lifetime", async () => {
  const resolvers = [];
  const fixture = harness(() => new Promise((resolve) => resolvers.push(resolve)));
  const stop = fixture.store.subscribe(() => {});
  fixture.usage();
  fixture.usage();
  assert.equal(fixture.reads(), 1);
  fixture.setNow(sampledAt + 9_000);
  resolvers.shift()(createLiveTokenSample(buckets, sampledAt));
  await settle();
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 0);
  assert.equal(fixture.reads(), 2);
  resolvers.shift()(createLiveTokenSample([{ timestampMs: sampledAt + 9_000, totalTokens: 1 }], sampledAt + 9_000));
  await settle();
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 0.1);
  assert.equal(fixture.store.getSnapshot().sampledAtMs, sampledAt + 9_000);
  stop();
});

test("sleep or backwards clock triggers calibration, and unmounted responses are ignored", async () => {
  const fixture = harness();
  const stop = fixture.store.subscribe(() => {});
  await settle();
  fixture.advance(60_000);
  await settle();
  assert.equal(fixture.reads(), 2);
  assert.equal(fixture.store.getSnapshot().tokensPerSecond, 0);
  fixture.advance(-120_000);
  await settle();
  assert.equal(fixture.reads(), 3);
  stop();
  let resolveRead;
  const unmounted = harness(() => new Promise((resolve) => { resolveRead = resolve; }));
  const unsubscribe = unmounted.store.subscribe(() => {});
  unsubscribe();
  resolveRead(createLiveTokenSample(buckets, sampledAt));
  await settle();
  assert.equal(unmounted.store.getSnapshot().status, "loading");
});
