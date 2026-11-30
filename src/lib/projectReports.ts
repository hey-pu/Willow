import type { QueryParams, ReportRequest, ReportRow } from "./api";

export function projectReportRequest(
  kind: ReportRequest["kind"],
  params: QueryParams,
  agent: string,
  project: string | null,
  sessionId?: string,
): ReportRequest {
  return {
    kind,
    query: {
      ...params,
      agent: agent || undefined,
      project: project === null ? undefined : project,
      sessionId,
    },
    granularity: "day",
  };
}

export function sortedProjectRows(rows: ReportRow[], search = "", unassigned = ""): ReportRow[] {
  const text = search.trim().toLocaleLowerCase();
  return rows.filter((row) => (row.project || unassigned).toLocaleLowerCase().includes(text)).sort((left, right) =>
    right.costUsd - left.costUsd || (left.project ?? "").localeCompare(right.project ?? ""));
}

export function projectListExportRequest(request: ReportRequest, search: string, rows: ReportRow[]): ReportRequest {
  return {
    ...request,
    query: { ...request.query, projects: search.trim() ? rows.map((row) => row.project ?? "") : undefined },
  };
}
