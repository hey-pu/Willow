import assert from "node:assert/strict";
import { test } from "node:test";
import { allocationWeight, calculateSubscriptionValues, legacyPlans, periodAt, subscriptionRowsForMonth } from "../src/lib/subscriptionPeriods.ts";
import { subscriptionMockRows } from "../src/lib/subscriptionMockPricing.ts";

test("renewal on the 31st clamps February and returns to March 31", () => {
  const period = periodAt(new Date(2024, 2, 1).getTime(), 31);
  assert.equal(period.start, new Date(2024, 1, 29).getTime());
  assert.equal(period.end, new Date(2024, 2, 31).getTime());
});

test("legacy single-agent and multi-agent plans retain their identity and terms", () => {
  const plans = legacyPlans(JSON.stringify([
    { id: "a", name: "A", monthlyUsd: 20, agent: "codex" },
    { id: "b", name: "B", monthlyUsd: 0, agents: ["claude-code", "codex"] },
  ]));
  assert.deepEqual(plans.map(({ id, monthlyUsd, agents, renewalDay }) => ({ id, monthlyUsd, agents, renewalDay })), [
    { id: "a", monthlyUsd: 20, agents: ["codex"], renewalDay: 1 },
    { id: "b", monthlyUsd: 0, agents: ["claude-code", "codex"], renewalDay: 1 },
  ]);
  assert.throws(() => legacyPlans("{"));
  assert.throws(() => legacyPlans(JSON.stringify([{ id: "broken" }])));
});

test("calendar month renewal uses exclusive next month boundary", () => {
  const period = periodAt(new Date(2026, 11, 15).getTime(), 1);
  assert.equal(period.start, new Date(2026, 11, 1).getTime());
  assert.equal(period.end, new Date(2027, 0, 1).getTime());
});

test("overlapping plans allocate each agent's value without duplication", () => {
  assert.equal(allocationWeight(20, [20, 80]), 0.2);
  assert.equal(allocationWeight(80, [20, 80]), 0.8);
  assert.equal(allocationWeight(0, [0, 0]), 0.5);
  assert.equal(allocationWeight(0, []), 0);
});

test("month navigation queries every period when renewal changes from the 8th to the 5th", async () => {
  const old = { name: "Old", monthlyUsd: 20, agents: ["codex"], renewalDay: 8, effectiveAt: new Date(2026, 9, 8).getTime() };
  const next = { name: "New", monthlyUsd: 25, agents: ["codex"], renewalDay: 5, effectiveAt: new Date(2026, 10, 8).getTime() };
  const plan = { id: "one", ...next, versions: [old, next] };
  const now = new Date(2027, 1, 8).getTime();
  const intervals = (month) => subscriptionRowsForMonth([plan], month, now)
    .map(({ start, end, terms }) => [start, end, terms.name]);
  assert.deepEqual(intervals(new Date(2026, 10, 1).getTime()), [
    [new Date(2026, 9, 8).getTime(), new Date(2026, 10, 8).getTime(), "Old"],
    [new Date(2026, 10, 8).getTime(), new Date(2026, 11, 5).getTime(), "New"],
  ]);
  assert.deepEqual(intervals(new Date(2026, 11, 1).getTime()), [
    [new Date(2026, 10, 8).getTime(), new Date(2026, 11, 5).getTime(), "New"],
    [new Date(2026, 11, 5).getTime(), new Date(2027, 0, 5).getTime(), "New"],
  ]);
  assert.deepEqual(intervals(new Date(2027, 0, 1).getTime()), [
    [new Date(2026, 11, 5).getTime(), new Date(2027, 0, 5).getTime(), "New"],
    [new Date(2027, 0, 5).getTime(), new Date(2027, 1, 5).getTime(), "New"],
  ]);
  const december = subscriptionRowsForMonth([plan], new Date(2026, 11, 1).getTime(), now);
  const january = subscriptionRowsForMonth([plan], new Date(2027, 0, 1).getTime(), now);
  const rows = [...december, january[1]];
  const requests = [];
  const values = await calculateSubscriptionValues([plan], rows, async (request) => {
    requests.push(request);
    return { byAgent: [{ agent: "codex", cost: 10 }] };
  });
  assert.deepEqual(values, [10, 10, 10]);
  assert.deepEqual(requests, [
    { sinceMs: new Date(2026, 10, 8).getTime(), untilMs: new Date(2026, 11, 5).getTime(), costMode: "calculate", subscriptionRoi: true },
    { sinceMs: new Date(2026, 11, 5).getTime(), untilMs: new Date(2027, 0, 5).getTime(), costMode: "calculate", subscriptionRoi: true },
    { sinceMs: new Date(2027, 0, 5).getTime(), untilMs: new Date(2027, 1, 5).getTime(), costMode: "calculate", subscriptionRoi: true },
  ]);
});

test("subscription demo prices distinguish modes and effective dates", () => {
  const rows = [{ date: "2026-10-14", cost: 10 }, { date: "2026-10-15", cost: 10 }];
  assert.deepEqual(subscriptionMockRows(rows, "auto").map((row) => row.cost), [10, 10]);
  assert.deepEqual(subscriptionMockRows(rows, "display").map((row) => row.cost), [5, 5]);
  assert.deepEqual(subscriptionMockRows(rows, "calculate").map((row) => row.cost), [20, 30]);
  assert.deepEqual(rows.map((row) => row.cost), [10, 10]);
});
