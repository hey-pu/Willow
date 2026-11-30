import assert from "node:assert/strict";
import { test } from "node:test";
import { createServer } from "vite";
import { modelSourceCountKey, reportModelDisplayName } from "../src/lib/modelDisplayNames.ts";

test("model source counts select singular and plural copy correctly", () => {
  assert.equal(modelSourceCountKey(0), "models.sourceCountPlural");
  assert.equal(modelSourceCountKey(1), "models.sourceCountSingular");
  assert.equal(modelSourceCountKey(2), "models.sourceCountPlural");
});

test("report labels use shared source names and retain raw IDs for conflicts and old reports", () => {
  const sharedName = [
    { agent: "qoder", rawModelId: "shared-model", displayName: "hungerG" },
    { agent: "codex", rawModelId: "shared-model", displayName: "hungerG" },
  ];
  assert.equal(reportModelDisplayName("shared-model", sharedName), "hungerG");
  assert.equal(reportModelDisplayName("shared-model", [
    sharedName[0],
    { ...sharedName[1], displayName: null },
  ]), "shared-model");
  assert.equal(reportModelDisplayName("old-model", []), "old-model");
  assert.equal(reportModelDisplayName(null, []), "");
  assert.equal(reportModelDisplayName("qoder-model", [
    { agent: "qoder", rawModelId: "qoder-model", displayName: "hungerG" },
  ]), "hungerG");
  assert.notEqual(
    JSON.stringify(["qoder", "qoder-model"]),
    JSON.stringify(["qoder", "codex-model"]),
  );
});

test("source display names persist independently while reports retain raw model IDs", async () => {
  const storage = new Map();
  globalThis.localStorage = {
    getItem: (key) => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, String(value)),
  };
  const server = await createServer({
    configFile: false,
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, watch: null, hmr: false },
    appType: "custom",
  });
  try {
    const { mockInvoke } = await server.ssrLoadModule("/src/lib/mockApi.ts");
    const before = await mockInvoke("get_models", {});
    const sharedBefore = before.find((model) => model.model === "gpt-5.2-codex");
    assert.ok(sharedBefore);
    const qoderSharedBefore = sharedBefore.sources.find((source) => source.agent === "qoder");
    const codexSharedBefore = sharedBefore.sources.find((source) => source.agent === "codex");
    assert.ok(qoderSharedBefore);
    assert.ok(codexSharedBefore);
    const originalTotal = {
      cost: sharedBefore.cost,
      totalTokens: sharedBefore.totalTokens,
      requests: sharedBefore.requests,
      qoderCost: qoderSharedBefore.cost,
      qoderTokens: qoderSharedBefore.totalTokens,
      codexCost: codexSharedBefore.cost,
      codexTokens: codexSharedBefore.totalTokens,
    };

    await mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "gpt-5.2-codex",
      displayName: "  hungerG  ",
    });
    await mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "qoder-demo-model",
      displayName: "hungerG",
    });

    const after = await mockInvoke("get_models", {});
    const sharedAfter = after.find((model) => model.model === "gpt-5.2-codex");
    const qoderSharedAfter = sharedAfter.sources.find((source) => source.agent === "qoder");
    const codexSharedAfter = sharedAfter.sources.find((source) => source.agent === "codex");
    const qoderSecond = after.find((model) => model.model === "qoder-demo-model");
    assert.equal(sharedAfter.model, "gpt-5.2-codex");
    assert.equal(sharedAfter.displayName, null);
    assert.equal(qoderSharedAfter.rawModelId, "gpt-5.2-codex");
    assert.equal(qoderSharedAfter.displayName, "hungerG");
    assert.equal(codexSharedAfter.rawModelId, "gpt-5.2-codex");
    assert.equal(codexSharedAfter.displayName, null);
    assert.equal(qoderSecond.sources[0].rawModelId, "qoder-demo-model");
    assert.equal(qoderSecond.sources[0].displayName, "hungerG");
    assert.deepEqual({
      cost: sharedAfter.cost,
      totalTokens: sharedAfter.totalTokens,
      requests: sharedAfter.requests,
      qoderCost: qoderSharedAfter.cost,
      qoderTokens: qoderSharedAfter.totalTokens,
      codexCost: codexSharedAfter.cost,
      codexTokens: codexSharedAfter.totalTokens,
    }, originalTotal);
    assert.deepEqual(
      after.reduce((sum, model) => sum + model.totalTokens, 0),
      before.reduce((sum, model) => sum + model.totalTokens, 0),
    );

    const request = {
      kind: "models",
      query: {},
      granularity: "day",
    };
    const report = await mockInvoke("get_usage_report", { request });
    const reportRow = report.rows.find((row) => row.model === "gpt-5.2-codex");
    assert.equal(reportRow.model, "gpt-5.2-codex");
    assert.ok(reportRow.modelMappings.some((mapping) =>
      mapping.agent === "qoder"
      && mapping.rawModelId === "gpt-5.2-codex"
      && mapping.displayName === "hungerG",
    ));
    assert.ok(reportRow.modelMappings.some((mapping) =>
      mapping.agent === "codex"
      && mapping.rawModelId === "gpt-5.2-codex"
      && mapping.displayName === null,
    ));
    const json = JSON.parse(await mockInvoke("render_usage_report", { request, format: "json" }));
    assert.equal(json.rows.find((row) => row.model === "gpt-5.2-codex").model, "gpt-5.2-codex");
    const csv = await mockInvoke("render_usage_report", { request, format: "csv" });
    assert.ok(csv.includes("modelMappings"));
    assert.ok(csv.includes("gpt-5.2-codex"));
    assert.ok(csv.includes("hungerG"));

    await assert.rejects(mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "gpt-5.2-codex",
      displayName: "two\nlines",
    }), /one line/);
    await assert.rejects(mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "gpt-5.2-codex",
      displayName: "two\u2028lines",
    }), /one line/);
    await assert.rejects(mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "gpt-5.2-codex",
      displayName: "界".repeat(81),
    }), /80 characters/);
    await assert.rejects(mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "missing-model",
      displayName: "hungerG",
    }), /no longer available/);
    const originalSetItem = globalThis.localStorage.setItem;
    globalThis.localStorage.setItem = () => { throw new Error("storage unavailable"); };
    await assert.rejects(mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "gpt-5.2-codex",
      displayName: "temporary",
    }), /storage unavailable/);
    globalThis.localStorage.setItem = originalSetItem;
    await mockInvoke("set_model_display_name", {
      agent: "qoder",
      rawModelId: "gpt-5.2-codex",
      displayName: " \t ",
    });
    const cleared = await mockInvoke("get_models", {});
    const clearedShared = cleared.find((model) => model.model === "gpt-5.2-codex");
    assert.equal(clearedShared.sources.find((source) => source.agent === "qoder").displayName, null);
    assert.equal(clearedShared.sources.find((source) => source.agent === "codex").displayName, null);
  } finally {
    await server.close();
    delete globalThis.localStorage;
  }
});
