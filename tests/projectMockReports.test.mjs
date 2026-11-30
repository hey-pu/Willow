import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

function createMockServer() {
  return createServer({
    configFile: false,
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, watch: null, hmr: false },
    appType: "custom",
  });
}

test("scoped project, trend, session and model mock reports reconcile", async () => {
  const server = await createMockServer();
  try {
    const { mockInvoke } = await server.ssrLoadModule("/src/lib/mockApi.ts");
    const report = async (kind, query) => mockInvoke("get_usage_report", {
      request: { kind, query, granularity: "day" },
    });
    const query = { project: "Willow", agent: "claude-code", costMode: "calculate" };
    const [projects, trends, models, sessions] = await Promise.all([
      report("projects", query), report("trends", query),
      report("models", query), report("sessions", query),
    ]);
    assert.equal(projects.rows.length, 1);
    assert.ok(sessions.rows.length > 0);
    const sum = (rows, field) => rows.reduce((total, row) => total + row[field], 0);
    for (const rows of [trends.rows, models.rows, sessions.rows]) {
      assert.equal(sum(rows, "totalTokens"), projects.rows[0].totalTokens);
      assert.equal(sum(rows, "requests"), projects.rows[0].requests);
      assert.ok(Math.abs(sum(rows, "costUsd") - projects.rows[0].costUsd) < 1e-8);
    }
    const session = sessions.rows.find((row) => row.sessionId === "fixture-midnight");
    assert.ok(session);
    const scope = { ...query, sessionId: session.sessionId };
    const sessionModels = await report("models", scope);
    assert.equal(sum(sessionModels.rows, "totalTokens"), session.totalTokens);
    assert.ok(Math.abs(sum(sessionModels.rows, "costUsd") - session.costUsd) < 1e-8);
    assert.equal((await report("models", { ...scope, project: "other-project" })).rows.length, 0);
    assert.equal((await report("trends", { ...scope, sessionId: "missing" })).rows.length, 0);
    assert.equal((await report("sessions", { ...scope, project: "" })).rows.length, 0);
    const allProjects = await report("projects", {});
    const chosen = allProjects.rows.slice(0, 2).map((row) => row.project);
    const selected = await report("projects", { projects: chosen });
    assert.deepEqual(selected.rows.map((row) => row.project).sort(), chosen.sort());
    assert.equal((await report("projects", { projects: [] })).rows.length, 0);
    const encoded = await mockInvoke("render_usage_report", {
      request: { kind: "projects", query: { projects: [] }, granularity: "day" },
      format: "json",
    });
    assert.deepEqual(JSON.parse(encoded).rows, []);
  } finally {
    await server.close();
  }
});

test("session JSON report unpriced models follow the exported session filters", async () => {
  const server = await createMockServer();
  try {
    const { mockInvoke } = await server.ssrLoadModule("/src/lib/mockApi.ts");
    const report = async (query) => JSON.parse(await mockInvoke("render_usage_report", {
      request: { kind: "sessions", query, granularity: "day" },
      format: "json",
    }));
    const query = {
      agent: "fixture-archive",
      search: "fixture-oldest-%_target",
      sinceMs: Date.now() - 30 * 86_400_000,
      costMode: "auto",
    };
    const archive = await report(query);
    assert.deepEqual(archive.request.query, query);
    assert.equal(archive.rows.length, 1);
    assert.equal(archive.rows[0].sessionId, query.search);
    assert.equal(archive.rows[0].requests, 57);
    assert.equal(archive.rows[0].costUsd, 5);
    assert.equal(archive.rows[0].priced, true);
    assert.deepEqual(archive.rows[0].models, ["archive-%_model", "archive-companion"]);
    assert.deepEqual(archive.unpricedModels, []);

    const unpriced = await report({ agent: "codex", search: "codex-mini-preview" });
    assert.ok(unpriced.rows.length > 0);
    assert.ok(unpriced.rows.every((row) => row.priced === false));
    assert.deepEqual(unpriced.unpricedModels, ["codex-mini-preview"]);

    for (const emptyQuery of [
      { ...query, agent: "claude-code" },
      { ...query, search: "missing-session" },
      { ...query, sinceMs: Date.now() },
      { ...query, untilMs: 0 },
    ]) {
      const empty = await report(emptyQuery);
      assert.deepEqual(empty.rows, []);
      assert.deepEqual(empty.unpricedModels, []);
    }
  } finally {
    await server.close();
  }
});
