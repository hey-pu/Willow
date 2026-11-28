import assert from "node:assert/strict";
import { test } from "node:test";
import { modelDistribution } from "../src/lib/modelDistribution.ts";

const row = (model, cost, totalTokens) => ({ model, cost, totalTokens });
const other = "Other";
const totalOf = (slices) => slices.reduce((sum, slice) => sum + slice.value, 0);

test("the two metrics rank independently and preserve totals", () => {
  const rows = Array.from({ length: 9 }, (_, i) => row(`paid-${i}`, i + 1, 10));
  rows.push(row("token-peak", 0, 1000));

  const costs = modelDistribution(rows, "cost", other);
  const tokens = modelDistribution(rows, "totalTokens", other);
  assert.deepEqual(costs.map(({ value }) => value), [9, 8, 7, 6, 5, 4, 3, 2, 1]);
  assert.equal(totalOf(costs), 45);
  assert.equal(costs.at(-1).name, other);
  assert.equal(tokens[0].name, "token-peak");
  assert.equal(tokens[0].value, 1000);
  assert.equal(tokens.length, 9);
  assert.equal(tokens.at(-1).name, other);
  assert.equal(tokens.at(-1).value, 20);
  assert.equal(totalOf(tokens), 1090);
  assert.deepEqual(modelDistribution([...rows].reverse(), "totalTokens", other), tokens);
});

test("full IDs disambiguate short names and keep colors consistent across metrics", () => {
  const names = ["anthropic/claude-sonnet-4-5", "claude-sonnet-4-5-20250929"];
  const rows = [row(names[0], 2, 100), row(names[1], 5, 20)];
  const costs = modelDistribution(rows, "cost", other);
  const tokens = modelDistribution(rows, "totalTokens", other);

  assert.deepEqual(tokens.map(({ name }) => name), names);
  assert.deepEqual(costs.map(({ name }) => name), [...names].reverse());
  assert.deepEqual(costs.map(({ color }) => color), tokens.map(({ color }) => color).reverse());
  assert.notEqual(tokens[0].color, tokens[1].color);
});

test("empty, all-zero, and exactly eight positive models do not add Other", () => {
  assert.deepEqual(modelDistribution([], "cost", other), []);
  assert.deepEqual(modelDistribution([row("zero", 0, 0)], "totalTokens", other), []);

  const exact = Array.from({ length: 8 }, (_, i) => row(`model-${i}`, 1, 8 - i));
  assert.equal(modelDistribution(exact, "cost", other).length, 8);
  assert.deepEqual(
    modelDistribution([...exact, row("zero", 0, 0)], "totalTokens", other),
    modelDistribution(exact, "totalTokens", other),
  );
});
