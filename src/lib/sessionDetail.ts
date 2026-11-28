import type { QueryParams } from "./api";

interface SessionDetailQuery extends QueryParams {
  agent: string;
  sessionId: string;
  refreshKey: number;
}

export function sessionDetailKey(query: SessionDetailQuery): string {
  const { agent, sessionId, sinceMs, untilMs, costMode, refreshKey } = query;
  return JSON.stringify([agent, sessionId, sinceMs, untilMs, costMode, refreshKey]);
}
