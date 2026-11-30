import { test } from "node:test";
import assert from "node:assert/strict";
import { formatWidgetTokenRate } from "../src/lib/widgetTokenRate.ts";

test("widget rate retains sparse activity and abbreviates large rates", () => {
  for (const [value, expected] of [
    [0, "0"], [0.1, "0.1"], [0.9, "0.9"], [320, "320"],
    [999.9, "999.9"], [999.99, "1k"], [1_000, "1k"], [12_500, "12.5k"],
    [999_999, "1M"], [12_500_000, "12.5M"], [12_500_000_000, "12.5B"],
    [12_500_000_000_000, "12.5T"], [1e18, "1.0e18"],
  ]) assert.equal(formatWidgetTokenRate(value), expected, String(value));
});

test("widget rate does not turn invalid readings into normal zero", () => {
  for (const value of [NaN, Infinity, -Infinity, -1]) {
    assert.equal(formatWidgetTokenRate(value), "—");
  }
});
