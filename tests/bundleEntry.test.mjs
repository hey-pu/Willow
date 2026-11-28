import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "vite";

const root = fileURLToPath(new URL("..", import.meta.url));
const isRechartsModule = (id) => /[/\\]node_modules[/\\]recharts[/\\]/.test(id);

test("the production entry defers Recharts to the chart pages", async (t) => {
  const bundle = await build({ root, mode: "production", logLevel: "silent", build: { write: false } });
  const outputs = Array.isArray(bundle) ? bundle : [bundle];
  const chunks = new Map(outputs.flatMap(({ output }) => output
    .filter((item) => item.type === "chunk")
    .map((chunk) => [chunk.fileName, chunk])));

  function staticClosure(roots) {
    const visited = new Set();
    function visit(fileName) {
      if (visited.has(fileName) || !chunks.has(fileName)) return;
      visited.add(fileName);
      for (const dependency of chunks.get(fileName).imports) visit(dependency);
    }
    for (const fileName of roots) visit(fileName);
    return [...visited].map((fileName) => chunks.get(fileName));
  }

  const entries = [...chunks.values()].filter(({ isEntry }) => isEntry);
  assert.ok(entries.length > 0, "the build must have a JavaScript entry");
  const staticChunks = staticClosure(entries.map(({ fileName }) => fileName));
  const staticBytes = staticChunks.reduce((bytes, { code }) => bytes + Buffer.byteLength(code), 0);
  const dynamicRoots = [...new Set(staticChunks.flatMap(({ dynamicImports }) => dynamicImports))];
  const rechartsModules = (items) => items.flatMap(({ modules }) => Object.keys(modules).filter(isRechartsModule));
  t.diagnostic(`Static entry JavaScript: ${staticBytes} B`);
  t.diagnostic(`Dynamic entry chunks: ${dynamicRoots.map((fileName) => chunks.get(fileName)?.name ?? fileName).join(", ")}`);
  assert.equal(rechartsModules(staticChunks).length, 0, "entry's static dependencies include Recharts");

  const models = dynamicRoots.find((fileName) => chunks.get(fileName)?.facadeModuleId?.endsWith("/pages/Models.tsx"));
  assert.ok(models, "Models remains a lazy entry");
  assert.ok(rechartsModules(staticClosure([models])).length > 0, "Models' dependency graph includes Recharts");
});
