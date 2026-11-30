import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";
import { rankProjects, primaryMetricValue, isPrimaryMetric } from "../src/lib/primaryMetricValue.ts";
import { modelDistribution } from "../src/lib/modelDistribution.ts";

const sample = Array.from({ length: 6 }, (_, index) => ({
  project: `project-${index + 1}`, cost: index + 1, totalTokens: 1000, sessions: 1, requests: 1,
})).concat({ project: "project-7", cost: 0.01, totalTokens: 100000, sessions: 1, requests: 1 });

test("seven-project ranking changes the selected six before limiting and resolves ties by project", () => {
  assert.deepEqual(rankProjects(sample, "tokens", 6).map((row) => row.project),
    ["project-7", "project-1", "project-2", "project-3", "project-4", "project-5"]);
  assert.deepEqual(rankProjects(sample, "cost", 6).map((row) => row.project),
    ["project-6", "project-5", "project-4", "project-3", "project-2", "project-1"]);
  assert.deepEqual(rankProjects([...sample].reverse(), "tokens", 6), rankProjects(sample, "tokens", 6));
  assert.equal(primaryMetricValue(sample[6], "tokens"), 100000);
  assert.equal(primaryMetricValue(sample[6], "cost"), 0.01);
  assert.deepEqual(rankProjects([], "tokens", 6), []);
  assert.deepEqual(rankProjects(sample, "tokens", 0), []);
  assert.equal(sample[0].project, "project-1");
});

test("token distribution includes unpriced usage and avoids zero-denominator slices", () => {
  const rows = sample.map((row) => ({ ...row, model: row.project, cost: row.project === "project-7" ? 0 : row.cost, priced: row.project !== "project-7" }));
  const tokens = modelDistribution(rows, "tokens", "Other", 6);
  const costs = modelDistribution(rows, "cost", "Other", 6);
  assert.equal(tokens[0].key, "model:project-7");
  assert.equal(tokens.reduce((sum, row) => sum + row.value, 0), 106000);
  assert.ok(costs.every((row) => row.key !== "model:project-7"));
  assert.deepEqual(modelDistribution([{ model: "zero", cost: 0, totalTokens: 0 }], "tokens", "Other"), []);
});

test("mock preference defaults and persistence remain independent; project API honors optional sort and limit", async () => {
  const values = new Map();
  globalThis.localStorage = {
    getItem: (key) => values.get(key) ?? null,
    setItem: (key, value) => values.set(key, String(value)),
  };
  const server = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, server: { middlewareMode: true, watch: null, hmr: false }, appType: "custom" });
  try {
    const { mockInvoke } = await server.ssrLoadModule("/src/lib/mockApi.ts");
    assert.equal(await mockInvoke("get_primary_metric"), "tokens");
    await mockInvoke("set_token_unit", { unit: "international" });
    await mockInvoke("set_tray_mode", { mode: "off" });
    await mockInvoke("set_cost_mode", { mode: "calculate" });
    await mockInvoke("set_primary_metric", { metric: "cost" });
    assert.equal(await mockInvoke("get_primary_metric"), "cost");
    assert.equal(await mockInvoke("get_token_unit"), "international");
    assert.equal(await mockInvoke("get_tray_mode"), "off");
    assert.equal(await mockInvoke("get_cost_mode"), "calculate");
    await assert.rejects(mockInvoke("set_primary_metric", { metric: "invalid" }), /Invalid primary metric/);
    assert.equal(await mockInvoke("get_primary_metric"), "cost");
    const all = await mockInvoke("get_projects", {});
    assert.deepEqual(await mockInvoke("get_projects", { sortBy: "tokens", limit: 2 }), rankProjects(all, "tokens", 2));
    assert.deepEqual(await mockInvoke("get_projects", { limit: 3 }), rankProjects(all, "cost", 3));
    await assert.rejects(mockInvoke("get_projects", { sortBy: "invalid" }), /Invalid project sort metric/);
    assert.deepEqual(await mockInvoke("get_projects", { sinceMs: Date.now() + 86400000, sortBy: "tokens", limit: 0 }), []);
    assert.equal(isPrimaryMetric("tokens"), true);
    assert.equal(isPrimaryMetric("usd"), false);
    const originalSet = globalThis.localStorage.setItem;
    globalThis.localStorage.setItem = () => { throw new Error("disk full"); };
    await assert.rejects(mockInvoke("set_primary_metric", { metric: "tokens" }), /disk full/);
    globalThis.localStorage.setItem = originalSet;
    assert.equal(await mockInvoke("get_primary_metric"), "cost");
  } finally {
    await server.close();
    delete globalThis.localStorage;
  }
});
