import assert from "node:assert/strict";
import { test } from "node:test";
import { sessionDetailKey } from "../src/lib/sessionDetail.ts";

const query = {
  agent: "codex",
  sessionId: "thread:42",
  sinceMs: 1000,
  untilMs: 2000,
  costMode: "auto",
  refreshKey: 1,
};

test("detail cache uses each field of the query for both reads and writes", () => {
  const key = sessionDetailKey(query);
  const rows = [{ model: "gpt-5.2-codex" }];
  const cache = new Map([[key, rows]]);

  assert.equal(cache.get(sessionDetailKey({ ...query })), rows);
  for (const different of [
    { agent: "claude-code" },
    { sessionId: "thread:43" },
    { sinceMs: undefined },
    { sinceMs: 0 },
    { untilMs: undefined },
    { untilMs: 2001 },
    { costMode: "calculate" },
    { costMode: "display" },
    { refreshKey: 2 },
  ]) {
    assert.equal(cache.has(sessionDetailKey({ ...query, ...different })), false);
  }
});

test("delimiters inside session identifiers cannot alias a different session", () => {
  assert.notEqual(
    sessionDetailKey({ ...query, agent: "foo:bar", sessionId: "baz" }),
    sessionDetailKey({ ...query, agent: "foo", sessionId: "bar:baz" }),
  );
});
