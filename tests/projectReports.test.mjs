import { test } from "node:test";
import assert from "node:assert/strict";
import { projectListExportRequest, projectReportRequest, sortedProjectRows } from "../src/lib/projectReports.ts";

test("session report preserves empty project, agent, session and global scope", () => {
  const params = { sinceMs: 100, untilMs: 200, costMode: "display" };
  assert.deepEqual(projectReportRequest("models", params, "codex", "", "session-1"), {
    kind: "models",
    query: { ...params, agent: "codex", project: "", sessionId: "session-1" },
    granularity: "day",
  });
  assert.equal(projectReportRequest("projects", params, "", null).query.project, undefined);
});

test("project ranking keeps all rows and does not mutate the report", () => {
  const rows = Array.from({ length: 25 }, (_, index) => ({ project: `project-${index}`, costUsd: index }));
  const sorted = sortedProjectRows(rows);
  assert.equal(sorted.length, 25);
  assert.equal(sorted[0].project, "project-24");
  assert.equal(sorted[24].project, "project-0");
  assert.equal(rows[0].project, "project-0");
});

test("project search matches only displayed project names, including unassigned", () => {
  const rows = [
    { project: "", costUsd: 2, models: ["some-model"] },
    { project: "Willow", costUsd: 1, models: ["other"] },
  ];
  assert.deepEqual(sortedProjectRows(rows, "MODEL", "Unassigned"), []);
  assert.equal(sortedProjectRows(rows, "unassigned", "Unassigned")[0].project, "");
  assert.equal(sortedProjectRows(rows, "WILL", "Unassigned")[0].project, "Willow");
  assert.equal(sortedProjectRows(rows, "", "Unassigned").length, 2);
});

test("filtered export includes every matching project and preserves empty keys", () => {
  const rows = Array.from({ length: 25 }, (_, index) => ({ project: `project-${index}`, costUsd: index }));
  rows.push({ project: "", costUsd: 50 });
  const request = projectReportRequest("projects", { costMode: "auto" }, "codex", null);
  const exportRequest = projectListExportRequest(request, "project", rows);
  assert.equal(exportRequest.query.projects.length, 26);
  assert.ok(exportRequest.query.projects.includes(""));
  assert.equal(exportRequest.query.agent, "codex");
  assert.deepEqual(projectListExportRequest(request, "absent", []).query.projects, []);
  assert.equal(projectListExportRequest(request, "", rows).query.projects, undefined);
});
