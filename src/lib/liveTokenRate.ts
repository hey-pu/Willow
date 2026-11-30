import type { LiveTokenBucket, LiveTokenSample } from "./api";

export const LIVE_TOKEN_WINDOW_MS = 10_000;
export const GENERATION_TOKEN_WINDOW_MS = 3_000;

export function createLiveTokenSample(
  buckets: LiveTokenBucket[],
  sampledAtMs: number,
  generationBuckets = buckets,
): LiveTokenSample {
  const combined = new Map<number, number>();
  for (const bucket of buckets) {
    if (bucket.timestampMs > sampledAtMs - LIVE_TOKEN_WINDOW_MS && bucket.timestampMs <= sampledAtMs) {
      combined.set(bucket.timestampMs, (combined.get(bucket.timestampMs) ?? 0) + bucket.totalTokens);
    }
  }
  return {
    sampledAtMs,
    windowMs: LIVE_TOKEN_WINDOW_MS,
    buckets: [...combined].sort(([first], [second]) => first - second)
      .map(([timestampMs, totalTokens]) => ({ timestampMs, totalTokens })),
    generationWindowMs: GENERATION_TOKEN_WINDOW_MS,
    generationBuckets: generationBuckets.filter((bucket) =>
      bucket.timestampMs > sampledAtMs - GENERATION_TOKEN_WINDOW_MS && bucket.timestampMs <= sampledAtMs),
  };
}

export function liveTokenValue(sample: LiveTokenSample, nowMs: number) {
  const totalTokens = sample.buckets.reduce((total, bucket) =>
    bucket.timestampMs > nowMs - sample.windowMs && bucket.timestampMs <= nowMs
      ? total + bucket.totalTokens : total, 0);
  const generationTotalTokens = sample.generationBuckets.reduce((total, bucket) =>
    bucket.timestampMs > nowMs - sample.generationWindowMs && bucket.timestampMs <= nowMs
      ? total + bucket.totalTokens : total, 0);
  const generationActiveSeconds = sample.generationBuckets.filter((bucket) =>
    bucket.timestampMs > nowMs - sample.generationWindowMs && bucket.timestampMs <= nowMs).length;
  return {
    totalTokens,
    tokensPerSecond: totalTokens / (sample.windowMs / 1_000),
    generationTotalTokens,
    generationTokensPerSecond: generationActiveSeconds > 0 ? generationTotalTokens / generationActiveSeconds : 0,
  };
}

export function formatLiveTokenRate(value: number): string {
  return value.toLocaleString(undefined, { maximumFractionDigits: 1 });
}

export interface LiveTokenState {
  status: "loading" | "ready" | "error";
  totalTokens: number | null;
  tokensPerSecond: number | null;
  generationTotalTokens: number | null;
  generationTokensPerSecond: number | null;
  sampledAtMs: number | null;
  nowMs: number | null;
}

interface LiveTokenDependencies {
  read: () => Promise<LiveTokenSample>;
  now: () => number;
  isVisible: () => boolean;
  everySecond: (callback: () => void) => () => void;
  onUsage: (callback: () => void) => () => void;
  onShow: (callback: () => void) => () => void;
}

export function createLiveTokenRateStore(dependencies: LiveTokenDependencies) {
  const listeners = new Set<() => void>();
  let state: LiveTokenState = { status: "loading", totalTokens: null, tokensPerSecond: null, generationTotalTokens: null, generationTokensPerSecond: null, sampledAtMs: null, nowMs: null };
  let sample: LiveTokenSample | null = null;
  let previousTickMs = 0;
  let generation = 0;
  let pending = false;
  let queued = false;
  let cleanup: (() => void) | null = null;
  let stopTimer: (() => void) | null = null;

  const publish = (next: LiveTokenState) => {
    state = next;
    listeners.forEach((listener) => listener());
  };

  const render = () => {
    if (!sample || state.status === "error") return;
    const nowMs = dependencies.now();
    publish({ status: "ready", ...liveTokenValue(sample, nowMs), sampledAtMs: sample.sampledAtMs, nowMs });
  };

  const refresh = async () => {
    if (!listeners.size || !dependencies.isVisible()) return;
    if (pending) {
      queued = true;
      return;
    }
    pending = true;
    const currentGeneration = generation;
    try {
      const next = await dependencies.read();
      if (currentGeneration !== generation || !listeners.size) return;
      if (next.windowMs !== LIVE_TOKEN_WINDOW_MS || !Number.isFinite(next.sampledAtMs) ||
          !Array.isArray(next.buckets) || !Array.isArray(next.generationBuckets) ||
          !Number.isFinite(next.generationWindowMs) || next.generationWindowMs <= 0 || next.generationBuckets.some((bucket) =>
            !Number.isFinite(bucket.timestampMs) || !Number.isFinite(bucket.totalTokens) || bucket.totalTokens < 0) ||
          next.buckets.some((bucket) =>
            !Number.isFinite(bucket.timestampMs) || !Number.isFinite(bucket.totalTokens) || bucket.totalTokens < 0)) {
        throw new Error("Invalid live token sample");
      }
      sample = next;
      const nowMs = dependencies.now();
      previousTickMs = nowMs;
      publish({ status: "ready", ...liveTokenValue(next, nowMs), sampledAtMs: next.sampledAtMs, nowMs });
    } catch {
      if (currentGeneration === generation && listeners.size) {
        publish({ status: "error", totalTokens: null, tokensPerSecond: null, generationTotalTokens: null, generationTokensPerSecond: null, sampledAtMs: null, nowMs: null });
      }
    } finally {
      if (currentGeneration === generation) {
        pending = false;
        if (queued) {
          queued = false;
          void refresh();
        }
      }
    }
  };

  const tick = () => {
    const now = dependencies.now();
    if (now - previousTickMs > 3_000 || now < previousTickMs) void refresh();
    previousTickMs = now;
    render();
  };

  const visibilityChanged = () => {
    stopTimer?.();
    stopTimer = null;
    if (!dependencies.isVisible()) return;
    render();
    stopTimer = dependencies.everySecond(tick);
    void refresh();
  };

  return {
    getSnapshot: () => state,
    refresh,
    subscribe(listener: () => void) {
      listeners.add(listener);
      if (listeners.size === 1) {
        const stopUsage = dependencies.onUsage(() => void refresh());
        const stopShow = dependencies.onShow(visibilityChanged);
        cleanup = () => {
          stopUsage();
          stopShow();
          stopTimer?.();
          stopTimer = null;
        };
        visibilityChanged();
      }
      return () => {
        listeners.delete(listener);
        if (!listeners.size) {
          cleanup?.();
          cleanup = null;
          generation++;
          pending = false;
          queued = false;
          sample = null;
          state = { status: "loading", totalTokens: null, tokensPerSecond: null, generationTotalTokens: null, generationTokensPerSecond: null, sampledAtMs: null, nowMs: null };
        }
      };
    },
  };
}
