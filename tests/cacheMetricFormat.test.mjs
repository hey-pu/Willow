import { test } from "node:test";
import assert from "node:assert/strict";
import { formatCacheRatio, formatCacheSavings } from "../src/lib/cacheMetricFormat.ts";

test("cache metrics preserve unknown, zero, ratio and negative savings", () => {
  assert.equal(formatCacheRatio(null, "unknown"), "unknown");
  assert.equal(formatCacheRatio(undefined, "unknown"), "unknown");
  assert.equal(formatCacheRatio(0, "unknown"), "0.0%");
  assert.equal(formatCacheRatio(0.4, "unknown"), "40.0%");
  assert.equal(formatCacheSavings(null, "unknown"), "unknown");
  assert.equal(formatCacheSavings(0, "unknown"), "$0.00");
  assert.equal(formatCacheSavings(-4, "unknown"), "−$4.00");
  assert.equal(formatCacheSavings(-0.001, "unknown"), "−$0.0010");
});
