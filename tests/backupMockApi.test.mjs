import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

test("browser backup API protects demonstration data and requires the desktop file entry points", async () => {
  const server = await createServer({ server: { middlewareMode: true }, appType: "custom" });
  try {
    const { mockInvoke } = await server.ssrLoadModule("/src/lib/mockApi.ts");
    const status = await mockInvoke("get_backup_status");
    assert.deepEqual(status, {
      collectionReady: true,
      canRestore: false,
      restoredPendingCollection: false,
      recoveryPending: false,
    });
    await assert.rejects(mockInvoke("create_usage_backup", {
      appearance: { theme: "dark", accent: "emerald" },
    }), /desktop app/);
    await assert.rejects(mockInvoke("preview_usage_backup"), /desktop app/);
    await assert.rejects(mockInvoke("restore_usage_backup", {
      path: "example.willowbackup",
      backupId: "example",
    }), /empty database/);
    assert.equal(await mockInvoke("get_restored_backup_preferences"), null);
    assert.equal(await mockInvoke("acknowledge_restored_backup_preferences"), undefined);
    assert.deepEqual(await mockInvoke("get_backup_status"), status);
  } finally {
    await server.close();
  }
});
