import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

test("DeepSeek Harness is available in preview source selection and keeps custom directories", async () => {
  const server = await createServer({
    configFile: false,
    optimizeDeps: { noDiscovery: true },
    server: { middlewareMode: true, watch: null, hmr: false },
    appType: "custom",
  });
  try {
    const { mockInvoke } = await server.ssrLoadModule("/src/lib/mockApi.ts");
    const source = async () => (await mockInvoke("get_sources"))
      .find((item) => item.agent === "deepseek-harness");
    const initial = await source();
    assert.ok(initial, "source selection must include DeepSeek Harness");
    assert.equal(initial.label, "DeepSeek Harness");
    assert.equal(initial.capability, "read");
    assert.equal(initial.detected, false);

    const args = { agent: "deepseek-harness", path: "/fixtures/harness" };
    await mockInvoke("add_source_dir", args);
    await mockInvoke("add_source_dir", args);
    const added = await source();
    assert.equal(added.detected, true);
    assert.deepEqual(added.customDirs, [args.path]);
    assert.deepEqual(added.dirs, [args.path]);

    await mockInvoke("remove_source_dir", args);
    const removed = await source();
    assert.equal(removed.detected, false);
    assert.deepEqual(removed.customDirs, []);
  } finally {
    await server.close();
  }
});
