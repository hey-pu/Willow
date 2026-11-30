// Deterministic mock backend for the browser preview (design QA).
// Loaded lazily by api.ts only when the app runs outside Tauri, so it
// never affects the packaged app. Data is seeded, not random: reloading
// the page renders identical numbers, which keeps screenshot diffs clean.

import type {
  Block,
  Budget,
  BudgetNotice,
  CostMode,
  DailyRow,
  ModelRow,
  ModelSourceRow,
  ModelMapping,
  Overview,
  PriceRule,
  PricingStatus,
  ProjectRow,
  QueryParams,
  ReportRequest,
  ReportRow,
  UsageReport,
  ScanStats,
  SessionCursor,
  SessionRow,
  SessionsPageData,
  SessionsPageQuery,
  SourceInfo,
} from "./api";
import { createLiveTokenSample } from "./liveTokenRate";
import { isPrimaryMetric, rankProjects } from "./primaryMetricValue";
import { blockLookbackSinceMs, pickActiveBlock } from "./blocks";
import { startOfDay, startOfToday } from "./dates";
import { agentLabel } from "./format";
import { subscriptionMockRows } from "./subscriptionMockPricing";
import {
  MODEL_DISPLAY_NAMES_STORAGE_KEY,
  normalizeModelDisplayName,
  type ModelDisplayNames,
} from "./modelDisplayNames";

/** Small LCG; stable across reloads for a given seed. */
function makeRng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 4294967296;
  };
}

const AGENTS = ["claude-code", "codex", "kimi"] as const;
/** Rough daily spend scale per agent, in USD. */
const AGENT_SCALE: Record<string, number> = {
  "claude-code": 27.4,
  codex: 9.6,
  kimi: 1.7,
};
const AGENT_MODELS: Record<string, [string, number][]> = {
  "claude-code": [
    ["claude-sonnet-4-5-20250929", 0.63],
    ["claude-opus-4-5-20251101", 0.37],
  ],
  codex: [
    ["gpt-5.2-codex", 0.94],
    ["codex-mini-preview", 0.06],
  ],
  kimi: [["kimi-k2.6", 1]],
};
/** Models with no known price: priced: false, cost counted as $0. */
const UNPRICED = new Set(["codex-mini-preview"]);
const PROJECTS = [
  "Willow",
  "meridian-api",
  "ledger-sync",
  "blog-astro",
  "infra-scripts",
];

function fmtDate(ms: number): string {
  const d = new Date(ms);
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${d.getFullYear()}-${mm}-${dd}`;
}

function emptyRow(date: string, agent: string): DailyRow {
  return {
    date,
    agent,
    cost: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheCreationTokens: 0,
    cacheReadTokens: 0,
    totalTokens: 0,
    requests: 0,
  };
}

/** Fill token/request fields from a cost figure, with seeded jitter. */
function fill(row: DailyRow, cost: number, rnd: () => number): DailyRow {
  row.cost = cost;
  row.inputTokens = Math.round(cost * 41_000 * (0.8 + rnd() * 0.4));
  row.outputTokens = Math.round(cost * 12_500 * (0.8 + rnd() * 0.4));
  row.cacheCreationTokens = Math.round(cost * 96_000 * (0.7 + rnd() * 0.6));
  row.cacheReadTokens = Math.round(cost * 690_000 * (0.7 + rnd() * 0.6));
  row.totalTokens =
    row.inputTokens +
    row.outputTokens +
    row.cacheCreationTokens +
    row.cacheReadTokens;
  row.requests = Math.max(1, Math.round(cost * 11 * (0.7 + rnd() * 0.6)));
  return row;
}

/** Per-(day, agent) usage for the last 120 days, weekday-weighted. */
function allDaily(): DailyRow[] {
  const rnd = makeRng(20260703);
  const rows: DailyRow[] = [];
  for (let back = 119; back >= 0; back--) {
    const day = new Date(startOfToday());
    day.setDate(day.getDate() - back); // calendar days: DST-safe
    const dayMs = day.getTime();
    const weekday = new Date(dayMs).getDay();
    const weekend = weekday === 0 || weekday === 6;
    for (const agent of AGENTS) {
      // Some quiet days; weekends lighter. "Today" always has usage so
      // the preview surfaces (quick panel, notch bar) never show $0.00.
      if (back > 0 && rnd() < (weekend ? 0.45 : 0.12)) continue;
      const scale = AGENT_SCALE[agent] * (weekend ? 0.35 : 1);
      const cost = scale * (0.25 + rnd() * 1.5);
      rows.push(fill(emptyRow(fmtDate(dayMs), agent), cost, rnd));
    }
  }
  return rows;
}

const DAILY = allDaily();

function inRange(row: DailyRow, sinceMs?: number, untilMs?: number): boolean {
  const ms = new Date(`${row.date}T12:00:00`).getTime();
  if (sinceMs != null && ms < sinceMs) return false;
  if (untilMs != null && ms >= untilMs) return false;
  return true;
}

function filtered(args?: Record<string, unknown>): DailyRow[] {
  const sinceMs = args?.sinceMs as number | undefined;
  const untilMs = args?.untilMs as number | undefined;
  return DAILY.filter((r) => inRange(r, sinceMs, untilMs));
}

function overview(rows: DailyRow[]): Overview {
  const totals = {
    cost: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheCreationTokens: 0,
    cacheReadTokens: 0,
    totalTokens: 0,
    requests: 0,
    sessions: 0,
    activeDays: new Set(rows.map((r) => r.date)).size,
  };
  const byAgent = new Map<
    string,
    { agent: string; cost: number; totalTokens: number; requests: number; sessions: number }
  >();
  for (const r of rows) {
    totals.cost += r.cost;
    totals.inputTokens += r.inputTokens;
    totals.outputTokens += r.outputTokens;
    totals.cacheCreationTokens += r.cacheCreationTokens;
    totals.cacheReadTokens += r.cacheReadTokens;
    totals.totalTokens += r.totalTokens;
    totals.requests += r.requests;
    const a = byAgent.get(r.agent) ?? {
      agent: r.agent,
      cost: 0,
      totalTokens: 0,
      requests: 0,
      sessions: 0,
    };
    a.cost += r.cost;
    a.totalTokens += r.totalTokens;
    a.requests += r.requests;
    byAgent.set(r.agent, a);
  }
  for (const a of byAgent.values()) {
    a.sessions = Math.max(1, Math.round(a.requests / 23));
    totals.sessions += a.sessions;
  }
  return {
    totals,
    byAgent: [...byAgent.values()].sort((x, y) => y.cost - x.cost),
  };
}

function hourly(): DailyRow[] {
  const rnd = makeRng(42);
  const rows: DailyRow[] = [];
  for (let h = 8; h <= 23; h++) {
    // Morning ramp, afternoon dip, evening peak.
    const hump =
      h < 12 ? (h - 7) / 5 : h < 15 ? 0.4 : h < 20 ? 0.7 + (h - 15) * 0.12 : 1.1;
    for (const agent of AGENTS) {
      if (rnd() < 0.35) continue;
      const cost = AGENT_SCALE[agent] * 0.09 * hump * (0.5 + rnd());
      rows.push(
        fill(emptyRow(`${String(h).padStart(2, "0")}:00`, agent), cost, rnd),
      );
    }
  }
  return rows;
}

function savedModelDisplayNames(): ModelDisplayNames {
  try {
    const encoded = localStorage.getItem(MODEL_DISPLAY_NAMES_STORAGE_KEY);
    const decoded: unknown = encoded ? JSON.parse(encoded) : {};
    return decoded && typeof decoded === "object" && !Array.isArray(decoded)
      ? decoded as ModelDisplayNames
      : {};
  } catch {
    return {};
  }
}

function emptyModelSource(agent: string, rawModelId: string, displayName: string | null): ModelSourceRow {
  return {
    agent,
    rawModelId,
    displayName,
    cost: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheCreationTokens: 0,
    cacheReadTokens: 0,
    totalTokens: 0,
    requests: 0,
    priced: !UNPRICED.has(rawModelId),
    cacheReadRatio: null,
    cacheNetSavings: null,
  };
}

function emptyModelRow(rawModelId: string): ModelRow {
  return {
    model: rawModelId,
    displayName: null,
    sources: [],
    cost: 0,
    inputTokens: 0,
    outputTokens: 0,
    cacheCreationTokens: 0,
    cacheReadTokens: 0,
    totalTokens: 0,
    requests: 0,
    priced: !UNPRICED.has(rawModelId),
    cacheReadRatio: null,
    cacheNetSavings: null,
  };
}

function models(rows: DailyRow[]): ModelRow[] {
  if (rows.length === 0) return [];
  const summaries = new Map<string, ModelRow>();
  const sourceRows = new Map<string, ModelSourceRow>();
  const displayNames = savedModelDisplayNames();
  for (const dailyRow of rows) {
    for (const [rawModelId, share] of AGENT_MODELS[dailyRow.agent] ?? []) {
      const priced = !UNPRICED.has(rawModelId);
      const summary = summaries.get(rawModelId) ?? emptyModelRow(rawModelId);
      const identity = JSON.stringify([dailyRow.agent, rawModelId]);
      const source = sourceRows.get(identity) ?? emptyModelSource(
        dailyRow.agent,
        rawModelId,
        displayNames[dailyRow.agent]?.[rawModelId] ?? null,
      );
      const cost = priced ? dailyRow.cost * share : 0;
      const inputTokens = Math.round(dailyRow.inputTokens * share);
      const outputTokens = Math.round(dailyRow.outputTokens * share);
      const cacheCreationTokens = Math.round(dailyRow.cacheCreationTokens * share);
      const cacheReadTokens = Math.round(dailyRow.cacheReadTokens * share);
      const totalTokens = Math.round(dailyRow.totalTokens * share);
      const requests = Math.round(dailyRow.requests * share);
      summary.cost += cost;
      summary.inputTokens += inputTokens;
      summary.outputTokens += outputTokens;
      summary.cacheCreationTokens += cacheCreationTokens;
      summary.cacheReadTokens += cacheReadTokens;
      summary.totalTokens += totalTokens;
      summary.requests += requests;
      source.cost += cost;
      source.inputTokens += inputTokens;
      source.outputTokens += outputTokens;
      source.cacheCreationTokens += cacheCreationTokens;
      source.cacheReadTokens += cacheReadTokens;
      source.totalTokens += totalTokens;
      source.requests += requests;
      sourceRows.set(identity, source);
      summaries.set(rawModelId, summary);
    }
  }
  const qoderIdentities = [
    ["qoder", "gpt-5.2-codex"],
    ["qoder", "qoder-demo-model"],
  ];
  for (const [agent, rawModelId] of qoderIdentities) {
    const summary = summaries.get(rawModelId) ?? emptyModelRow(rawModelId);
    const identity = JSON.stringify([agent, rawModelId]);
    const source = emptyModelSource(
      agent,
      rawModelId,
      displayNames[agent]?.[rawModelId] ?? null,
    );
    sourceRows.set(identity, source);
    summaries.set(rawModelId, summary);
  }
  for (const [rawModelId, summary] of summaries) {
    summary.sources = [...sourceRows.values()]
      .filter((source) => source.rawModelId === rawModelId)
      .sort((left, right) => compareText(left.agent, right.agent));
    const sourceNames = summary.sources.map((source) => source.displayName);
    const firstName = sourceNames[0];
    summary.displayName = firstName && sourceNames.every((name) => name === firstName)
      ? firstName
      : null;
  }
  return [...summaries.values()].sort((left, right) => right.cost - left.cost);
}

interface MockSession {
  agent: string;
  sessionId: string;
  project: string;
  usage: { timestamp: number; row: ModelRow }[];
}

function sessionFixtures(now = new Date()): MockSession[] {
  const rnd = makeRng(777);
  const usage = (timestamp: number, model: string, cost: number) => {
    const { date: _date, agent: _agent, ...counts } = fill(emptyRow("", ""), cost, rnd);
    const priced = !UNPRICED.has(model);
    return {
      timestamp,
      row: {
        ...counts,
        model,
        displayName: null,
        sources: [],
        priced,
        cost: priced ? cost : 0,
        cacheReadRatio: null,
        cacheNetSavings: null,
      },
    };
  };
  const today = startOfToday(now);
  const rows: MockSession[] = [
    {
      agent: "claude-code",
      sessionId: "fixture-midnight",
      project: "Willow",
      usage: [
        usage(today - 60_000, "claude-sonnet-4-5-20250929", 2),
        usage(today, "claude-sonnet-4-5-20250929", 3),
      ],
    },
    {
      agent: "fixture-archive",
      sessionId: "fixture-oldest-%_target",
      project: "archive-%_project",
      usage: [
        usage(startOfDay(27, now), "archive-%_model", 2),
        usage(startOfDay(27, now), "archive-companion", 3),
      ],
    },
  ];
  for (let i = 0; i < 303; i++) {
    const agent = AGENTS[i % AGENTS.length];
    // Share timestamps across agents and sessions to exercise cursor ties.
    const timestamp = startOfDay(1 + Math.floor(i / 12), now);
    const cost = AGENT_SCALE[agent] * (0.1 + rnd() * 0.9);
    rows.push({
      agent,
      sessionId: `${agent.slice(0, 2)}-${i.toString(16).padStart(4, "0")}`,
      project: PROJECTS[Math.floor(rnd() * PROJECTS.length)],
      usage: AGENT_MODELS[agent].map(([model, share]) =>
        usage(timestamp, model, cost * share),
      ),
    });
  }
  return rows;
}

function rangedSessionUsage(session: MockSession, params: QueryParams) {
  return session.usage.filter(({ timestamp }) =>
    (params.sinceMs == null || timestamp >= params.sinceMs)
    && (params.untilMs == null || timestamp < params.untilMs),
  );
}

function sessionUsageCost(row: ModelRow, mode: CostMode): number {
  if (mode === "calculate") return row.cost * 2;
  if (mode === "display") return row.cost / 2;
  return row.cost;
}

function compareText(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function compareSessions(a: SessionCursor, b: SessionCursor): number {
  return b.lastTs - a.lastTs || compareText(a.agent, b.agent) || compareText(a.sessionId, b.sessionId);
}

function sessions(params: QueryParams = {}): SessionRow[] {
  const rows: SessionRow[] = [];
  for (const session of sessionFixtures()) {
    const usage = rangedSessionUsage(session, params);
    if (usage.length === 0) continue;
    rows.push({
      agent: session.agent,
      sessionId: session.sessionId,
      project: session.project,
      firstTs: usage[0].timestamp,
      lastTs: usage[usage.length - 1].timestamp,
      cost: usage.reduce((sum, { row }) => sum + sessionUsageCost(row, params.costMode ?? costMode), 0),
      totalTokens: usage.reduce((sum, { row }) => sum + row.totalTokens, 0),
      requests: usage.reduce((sum, { row }) => sum + row.requests, 0),
      models: [...new Set(usage.map(({ row }) => row.model))].join(","),
    });
  }
  return rows.sort(compareSessions);
}

function sessionsPage(params: SessionsPageQuery = {}): SessionsPageData {
  const all = sessions(params);
  const agents = [...new Set(all.map((row) => row.agent))].sort(compareText);
  const search = params.search?.trim().toLowerCase() ?? "";
  const matching = all.filter((row) =>
    (params.agent == null || row.agent === params.agent)
    && (!search
      || row.project.toLowerCase().includes(search)
      || row.sessionId.toLowerCase().includes(search)
      || row.models.split(",").some((model) => model.toLowerCase().includes(search))),
  );
  const limit = Math.min(200, Math.max(1, params.limit ?? 50));
  const cursor = params.cursor;
  const remaining = cursor ? matching.filter((row) => compareSessions(row, cursor) > 0) : matching;
  const rows = remaining.slice(0, limit);
  const last = rows[rows.length - 1];
  return {
    rows,
    total: matching.length,
    nextCursor: last && remaining.length > rows.length
      ? { lastTs: last.lastTs, agent: last.agent, sessionId: last.sessionId }
      : null,
    agents,
  };
}

function mockReport(request: ReportRequest): UsageReport {
  const query = request.query;
  const filteredRows = filtered({ ...query }).filter((row) => !query.agent || row.agent === query.agent);
  const displayNames = savedModelDisplayNames();
  const base = (): ReportRow => ({
    period: null, model: null, agent: null, project: null, sessionId: null,
    firstTs: 0, lastTs: 0, inputTokens: 0, outputTokens: 0,
    cacheCreation5m: 0, cacheCreation1h: 0, cacheReadTokens: 0,
    totalTokens: 0, requests: 0, sessions: 0, costUsd: 0, priced: true,
    models: [], modelMappings: [], cacheReadRatio: null, cacheNetSavings: null,
  });
  let rows: ReportRow[];
  if (request.kind === "projects" || query.project != null || query.sessionId != null) {
    const groups = new Map<string, { row: ReportRow; sessions: Set<string> }>();
    const unpricedModels = new Set<string>();
    const search = query.search?.trim().toLowerCase() ?? "";
    for (const session of sessionFixtures()) {
      if (query.agent != null && session.agent !== query.agent) continue;
      if (query.project != null && session.project !== query.project) continue;
      if (query.projects != null && !query.projects.includes(session.project)) continue;
      if (query.sessionId != null && session.sessionId !== query.sessionId) continue;
      const usage = rangedSessionUsage(session, query);
      if (!usage.length || (search && ![session.project, session.sessionId, ...usage.map(({ row }) => row.model)]
        .some((value) => value.toLowerCase().includes(search)))) continue;
      for (const { timestamp, row } of usage) {
        const day = fmtDate(timestamp);
        let period = day;
        if (request.granularity === "hour") period = `${day} ${String(new Date(timestamp).getHours()).padStart(2, "0")}:00`;
        if (request.granularity === "month") period = day.slice(0, 7);
        if (request.granularity === "week") {
          const date = new Date(timestamp);
          date.setDate(date.getDate() - (date.getDay() + 6) % 7);
          period = fmtDate(date.getTime());
        }
        const identity = JSON.stringify([session.agent, session.sessionId]);
        const key = request.kind === "projects" ? session.project
          : request.kind === "sessions" ? identity
          : request.kind === "models" ? row.model : period;
        const group = groups.get(key) ?? { row: base(), sessions: new Set<string>() };
        if (request.kind === "projects") group.row.project = session.project;
        if (request.kind === "sessions") {
          group.row.project = session.project;
          group.row.agent = session.agent;
          group.row.sessionId = session.sessionId;
        }
        if (request.kind === "models") group.row.model = row.model;
        if (request.kind === "trends") group.row.period = period;
        group.sessions.add(identity);
        group.row.firstTs = group.row.firstTs ? Math.min(group.row.firstTs, timestamp) : timestamp;
        group.row.lastTs = Math.max(group.row.lastTs, timestamp);
        group.row.inputTokens += row.inputTokens;
        group.row.outputTokens += row.outputTokens;
        group.row.cacheCreation5m += row.cacheCreationTokens;
        group.row.cacheReadTokens += row.cacheReadTokens;
        group.row.totalTokens += row.totalTokens;
        group.row.requests += row.requests;
        group.row.costUsd += sessionUsageCost(row, query.costMode ?? costMode);
        group.row.priced &&= row.priced;
        if (!row.priced && row.totalTokens > 0) unpricedModels.add(row.model);
        if (!group.row.models.includes(row.model)) group.row.models.push(row.model);
        if (!group.row.modelMappings.some((mapping) =>
          mapping.agent === session.agent && mapping.rawModelId === row.model)) {
          group.row.modelMappings.push({
            agent: session.agent,
            rawModelId: row.model,
            displayName: displayNames[session.agent]?.[row.model] ?? null,
          });
        }
        groups.set(key, group);
      }
    }
    rows = [...groups.values()].map(({ row, sessions }) => ({ ...row, sessions: sessions.size }));
    if (request.kind === "sessions") rows.sort((left, right) => right.lastTs - left.lastTs);
    return { schemaVersion: 1, generatedAtMs: Date.now(), request, unpricedModels: [...unpricedModels].sort(), rows };
  } else if (request.kind === "models") {
    rows = models(filteredRows).map((row) => ({
      ...base(),
      model: row.model,
      inputTokens: row.inputTokens,
      outputTokens: row.outputTokens,
      cacheCreation5m: row.cacheCreationTokens,
      cacheReadTokens: row.cacheReadTokens,
      totalTokens: row.totalTokens,
      requests: row.requests,
      costUsd: row.cost,
      priced: row.priced,
      modelMappings: row.sources.map((source): ModelMapping => ({
        agent: source.agent,
        rawModelId: source.rawModelId,
        displayName: source.displayName,
      })),
    }));
  } else if (request.kind === "sessions") {
    const unpricedModels = new Set<string>();
    const search = query.search?.trim().toLowerCase() ?? "";
    rows = sessions(query).filter((row) =>
      (!query.agent || row.agent === query.agent)
      && (!query.project || row.project === query.project)
      && (!query.sessionId || row.sessionId === query.sessionId)
      && (!search || [row.project, row.sessionId, row.models].some((value) => value.toLowerCase().includes(search))),
    ).map((row) => {
      const session = sessionFixtures().find((item) => item.agent === row.agent && item.sessionId === row.sessionId);
      const usage = session ? rangedSessionUsage(session, query) : [];
      for (const { row } of usage) {
        if (!row.priced && row.totalTokens > 0) unpricedModels.add(row.model);
      }
      return {
        ...base(), agent: row.agent, sessionId: row.sessionId, project: row.project,
        firstTs: row.firstTs, lastTs: row.lastTs, totalTokens: row.totalTokens,
        inputTokens: usage.reduce((sum, item) => sum + item.row.inputTokens, 0),
        outputTokens: usage.reduce((sum, item) => sum + item.row.outputTokens, 0),
        cacheCreation5m: usage.reduce((sum, item) => sum + item.row.cacheCreationTokens, 0),
        cacheReadTokens: usage.reduce((sum, item) => sum + item.row.cacheReadTokens, 0),
        requests: row.requests, costUsd: row.cost, models: row.models.split(",").filter(Boolean),
        modelMappings: usage.map(({ row: usageRow }) => ({
          agent: session?.agent ?? row.agent,
          rawModelId: usageRow.model,
          displayName: displayNames[session?.agent ?? row.agent]?.[usageRow.model] ?? null,
        })),
        priced: usage.every((item) => item.row.priced),
      };
    });
    return { schemaVersion: 1, generatedAtMs: Date.now(), request, unpricedModels: [...unpricedModels].sort(), rows };
  } else {
    const groups = new Map<string, ReportRow>();
    const source = request.granularity === "hour" ? hourly().filter((row) => !query.agent || row.agent === query.agent) : filteredRows;
    for (const row of source) {
      let period = row.date;
      if (request.granularity === "month") period = period.slice(0, 7);
      if (request.granularity === "week") {
        const date = new Date(`${period}T00:00:00`);
        date.setDate(date.getDate() - (date.getDay() + 6) % 7);
        period = fmtDate(date.getTime());
      }
      const group = groups.get(period) ?? { ...base(), period };
      group.inputTokens += row.inputTokens;
      group.outputTokens += row.outputTokens;
      group.cacheCreation5m += row.cacheCreationTokens;
      group.cacheReadTokens += row.cacheReadTokens;
      group.totalTokens += row.totalTokens;
      group.requests += row.requests;
      group.costUsd += row.cost;
      groups.set(period, group);
    }
    rows = [...groups.values()];
  }
  return { schemaVersion: 1, generatedAtMs: Date.now(), request, unpricedModels: [...UNPRICED], rows };
}

function renderMockReport(request: ReportRequest, format: string): string {
  const report = mockReport(request);
  if (format === "json") return JSON.stringify(report, null, 2);
  const keys = ["period", "model", "agent", "project", "sessionId", "firstTs", "lastTs",
    "inputTokens", "outputTokens", "cacheCreation5m", "cacheCreation1h", "cacheReadTokens",
    "totalTokens", "requests", "sessions", "costUsd", "priced", "cacheReadRatioPercent",
    "cacheReadRatioStatus", "cacheNetSavingsUsd", "cacheNetSavingsStatus", "models", "modelMappings"];
  const csv = (value: unknown) => `"${String(value ?? "").replace(/"/g, '""')}"`;
  return "\ufeff" + [keys.join(","), ...report.rows.map((row) => [
    row.period, row.model, row.agent, row.project, row.sessionId, row.firstTs, row.lastTs,
    row.inputTokens, row.outputTokens, row.cacheCreation5m, row.cacheCreation1h, row.cacheReadTokens,
    row.totalTokens, row.requests, row.sessions, row.costUsd, row.priced,
    row.cacheReadRatio == null ? "" : row.cacheReadRatio * 100,
    row.cacheReadRatio == null ? "unknown" : "known", row.cacheNetSavings,
    row.cacheNetSavings == null ? "unknown" : "known", row.models.join(","),
    JSON.stringify(row.modelMappings),
  ].map(csv).join(","))].join("\r\n");
}

function sessionModels(params: QueryParams & { agent?: string; sessionId?: string } = {}): ModelRow[] {
  const session = sessionFixtures().find(({ agent, sessionId }) =>
    agent === params.agent && sessionId === params.sessionId,
  );
  if (!session) return [];

  const models = new Map<string, ModelRow>();
  for (const { row } of rangedSessionUsage(session, params)) {
    const cost = sessionUsageCost(row, params.costMode ?? costMode);
    const current = models.get(row.model);
    if (current) {
      current.cost += cost;
      current.inputTokens += row.inputTokens;
      current.outputTokens += row.outputTokens;
      current.cacheCreationTokens += row.cacheCreationTokens;
      current.cacheReadTokens += row.cacheReadTokens;
      current.totalTokens += row.totalTokens;
      current.requests += row.requests;
    } else {
      models.set(row.model, {
        ...row,
        cost,
        displayName: savedModelDisplayNames()[params.agent ?? ""]?.[row.model] ?? null,
        sources: [],
      });
    }
  }
  return [...models.values()].sort((a, b) => b.cost - a.cost);
}

function projects(rows: DailyRow[]): ProjectRow[] {
  const rnd = makeRng(99);
  const total = rows.reduce((s, r) => s + r.cost, 0);
  const shares = [0.41, 0.24, 0.17, 0.11, 0.07];
  return PROJECTS.map((project, i) => {
    const cost = total * shares[i] * (0.9 + rnd() * 0.2);
    return {
      project,
      cost,
      totalTokens: Math.round(cost * 810_000),
      requests: Math.max(1, Math.round(cost * 10.7)),
      sessions: Math.max(1, Math.round(cost / 9.3)),
    };
  }).sort((a, b) => b.cost - a.cost);
}

/** Per-agent 5-hour blocks (the backend computes them independently per
 *  agent): completed ones over the last few days, a gap, and a live block
 *  for claude-code (most recent activity) and codex. */
function allBlocks(): Block[] {
  const now = Date.now();
  const hour = 3_600_000;
  const minute = 60_000;
  const alignedNow = Math.floor(now / hour) * hour;
  const out: Block[] = [];
  const plan: { agent: string; seed: number; count: number; spacingH: number; scale: number }[] = [
    { agent: "claude-code", seed: 5, count: 5, spacingH: 9, scale: 1 },
    { agent: "codex", seed: 11, count: 3, spacingH: 13, scale: 0.45 },
  ];
  for (const { agent, seed, count, spacingH, scale } of plan) {
    const rnd = makeRng(seed);
    const models = (AGENT_MODELS[agent] ?? []).map(([m]) => m);
    for (let i = count; i >= 1; i--) {
      const start = alignedNow - i * spacingH * hour;
      const cost = (4.3 + rnd() * 21) * scale;
      out.push({
        id: `${agent}-blk-${i}`,
        agent,
        startMs: start,
        endMs: start + 5 * hour,
        actualEndMs: start + Math.round((2.1 + rnd() * 2.6) * hour),
        isActive: false,
        isGap: false,
        cost,
        totalTokens: Math.round(cost * 840_000),
        requests: Math.max(3, Math.round(cost * 11)),
        models,
        burnRateTpm: null,
        burnRateCostPerHour: null,
      });
    }
  }
  // An idle stretch between two claude-code blocks.
  out.push({
    id: "claude-code-gap-1",
    agent: "claude-code",
    startMs: alignedNow - 40 * hour,
    endMs: alignedNow - 36 * hour,
    actualEndMs: null,
    isActive: false,
    isGap: true,
    cost: 0,
    totalTokens: 0,
    requests: 0,
    models: [],
    burnRateTpm: null,
    burnRateCostPerHour: null,
  });
  const ccLive = alignedNow - 2 * hour;
  out.push({
    id: "claude-code-blk-live",
    agent: "claude-code",
    startMs: ccLive,
    endMs: ccLive + 5 * hour,
    actualEndMs: now - 3 * minute,
    isActive: true,
    isGap: false,
    cost: 12.47,
    totalTokens: 9_882_340,
    requests: 141,
    models: ["claude-sonnet-4-5-20250929", "claude-opus-4-5-20251101"],
    burnRateTpm: 68_430,
    burnRateCostPerHour: 5.93,
  });
  const cxLive = alignedNow - 3 * hour;
  out.push({
    id: "codex-blk-live",
    agent: "codex",
    startMs: cxLive,
    endMs: cxLive + 5 * hour,
    actualEndMs: now - 47 * minute,
    isActive: true,
    isGap: false,
    cost: 3.82,
    totalTokens: 3_104_220,
    requests: 52,
    models: ["gpt-5.2-codex"],
    burnRateTpm: 17_210,
    burnRateCostPerHour: 1.27,
  });
  // Most recent first, like the backend.
  return out.sort((a, b) => b.startMs - a.startMs);
}

function blocks(args?: Record<string, unknown>): Block[] {
  const sinceMs = (args?.sinceMs as number | undefined) ?? 0;
  const agent = args?.agent as string | undefined;
  return allBlocks().filter(
    (b) => b.endMs > sinceMs && (agent == null || b.agent === agent),
  );
}

let costMode: CostMode = "auto";
let mockPriceRules: PriceRule[] = [];
let mockBudgets: Budget[] = [];
let mockBudgetNotices: BudgetNotice[] = [];
const mockBudgetRevisions = new Map<string, number>();
function mockBudgetUsage() {
  const today = new Date();
  const dayStart = new Date(today.getFullYear(), today.getMonth(), today.getDate());
  const monthStart = new Date(today.getFullYear(), today.getMonth(), 1);
  return mockBudgets.filter((budget) => budget.enabled).map((budget) => {
    const periodStart = fmtDate((budget.period === "day" ? dayStart : monthStart).getTime());
    const rows = DAILY.filter((row) => row.date >= periodStart && row.date <= fmtDate(today.getTime())
      && (budget.agent === null || budget.agent === row.agent));
    const value = rows.reduce((sum, row) => sum + (budget.metric === "usd" ? row.cost : row.totalTokens), 0);
    const threshold = value >= budget.limit ? 100 : value >= budget.limit * 0.8 ? 80 : 0;
    const ruleRevision = mockBudgetRevisions.get(budget.id) ?? 0;
    if (budget.enabled && threshold > 0 && !mockBudgetNotices.some((notice) =>
      notice.budgetId === budget.id && notice.ruleRevision === ruleRevision && notice.period === budget.period && notice.periodStart === periodStart && notice.threshold >= threshold)) {
      mockBudgetNotices.push({
        budgetId: budget.id, ruleRevision, agent: budget.agent, metric: budget.metric, period: budget.period,
        periodStart, threshold, value, limit: budget.limit, createdAtMs: today.getTime(), read: false,
        unpricedRecords: 0, notificationError: null,
      });
    }
    return {
      budgetId: budget.id, value,
      pricedRequests: budget.metric === "usd" ? rows.reduce((sum, row) => sum + row.requests, 0) : 0,
      unknownRequests: 0,
      unpricedRecords: 0,
    };
  });
}
let pricing: PricingStatus = {
  source: "snapshot",
  snapshotDate: "2026-09-28",
  fetchedAtMs: null,
  modelCount: 1873,
  lastError: null,
  refreshing: false,
  unpricedModels: [...UNPRICED],
};

function sources(): SourceInfo[] {
  const home = "~/";
  const active: [string, string[], number][] = [
    ["claude-code", [`${home}.claude/projects`], 412],
    ["codex", [`${home}.codex/sessions`, `${home}.codex/archived_sessions`], 187],
    ["kimi", [`${home}.kimi/sessions`], 36],
  ];
  const inactive = [
    "deepseek-harness",
    "gemini",
    "copilot",
    "qwen",
    "opencode",
    "openclaw",
    "amp",
    "goose",
    "droid",
    "pi",
    "codebuff",
    "hermes",
    "kilo",
  ];
  return [
    ...active.map(([agent, dirs, fileCount]) => ({
      agent,
      label: agentLabel(agent),
      dirs: [...dirs, ...(mockSourceDirs[agent] ?? [])],
      fileCount,
      detected: true,
      hasUsage: fileCount > 0,
      variants: [],
      customDirs: mockSourceDirs[agent] ?? [],
      capability: "read" as const,
      lastScanMs: Date.now(),
      lastSuccessMs: fileCount ? Date.now() : null,
      recordCount: fileCount,
      reason: null,
    })),
    ...inactive.map((agent) => ({
      agent,
      label: agentLabel(agent),
      dirs: [...(mockSourceDirs[agent] ?? [])],
      fileCount: 0,
      detected: (mockSourceDirs[agent]?.length ?? 0) > 0,
      hasUsage: false,
      variants: [],
      customDirs: mockSourceDirs[agent] ?? [],
      capability: "read" as const,
      lastScanMs: Date.now(),
      lastSuccessMs: null,
      recordCount: 0,
      reason: null,
    })),
  ];
}

const mockSourceDirs: Record<string, string[]> = {};
let trayMode = "cost";
let notchEnabled = true;
let qoderCnRecording = false;

export async function mockInvoke<T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> {
  // Brief delay so loading states are visible and realistic in preview.
  await new Promise((r) => setTimeout(r, 90));
  switch (cmd) {
    case "get_backup_status":
      return { collectionReady: true, canRestore: false, restoredPendingCollection: false, recoveryPending: false } as T;
    case "get_restored_backup_preferences":
      return null as T;
    case "acknowledge_restored_backup_preferences":
      return undefined as T;
    case "confirm_start_collection":
      return { filesTotal: 507, filesParsed: 0, filesRemoved: 0, entriesInserted: 0, durationMs: 0 } satisfies ScanStats as T;
    case "create_usage_backup":
    case "preview_usage_backup":
      throw new Error("Backup files are available in the Willow desktop app.");
    case "restore_usage_backup":
      throw new Error("Restore requires an empty database. Browser preview contains demonstration usage.");
    case "get_usage_report":
      return mockReport(args?.request as ReportRequest) as T;
    case "render_usage_report":
      return renderMockReport(args?.request as ReportRequest, String(args?.format)) as T;
    case "get_subscription_state": {
      const raw = localStorage.getItem("tokbar-subscriptions-v2");
      const state = raw ? JSON.parse(raw) : null;
      if (state && state.schemaVersion !== 2) throw new Error("Unsupported subscription schema");
      return state as T;
    }
    case "save_subscription_state": {
      const raw = localStorage.getItem("tokbar-subscriptions-v2");
      const current = raw ? JSON.parse(raw) : null;
      if ((current?.revision ?? null) !== args?.expectedRevision) {
        throw new Error("Subscription state changed in another window");
      }
      const next = { schemaVersion: 2, revision: (current?.revision ?? 0) + 1, plans: args?.plans };
      localStorage.setItem("tokbar-subscriptions-v2", JSON.stringify(next));
      return next as T;
    }
    case "get_primary_metric":
      return (localStorage.getItem("tokbar-primary-metric") === "cost" ? "cost" : "tokens") as T;
    case "set_primary_metric":
      if (!isPrimaryMetric(args?.metric)) throw new Error("Invalid primary metric");
      localStorage.setItem("tokbar-primary-metric", args.metric);
      return undefined as T;
    case "get_token_unit":
      return (localStorage.getItem("tokbar-token-unit") === "international" ? "international" : "chinese") as T;
    case "set_token_unit":
      if (args?.unit !== "chinese" && args?.unit !== "international") throw new Error("Invalid token unit");
      localStorage.setItem("tokbar-token-unit", args.unit);
      return undefined as T;
    case "refresh_data":
      return {
        filesTotal: 507,
        filesParsed: 3,
        filesRemoved: 0,
        entriesInserted: 42,
        durationMs: 187,
      } satisfies ScanStats as T;
    case "get_live_token_rate":
      return createLiveTokenSample([], Date.now()) as T;
    case "get_overview": {
      const rows = filtered(args);
      const mode = args?.costMode;
      if (args?.subscriptionRoi === true && (mode === "auto" || mode === "calculate" || mode === "display")) {
        return overview(subscriptionMockRows(rows, mode)) as T;
      }
      return overview(rows) as T;
    }
    case "get_daily":
      return filtered(args) as T;
    case "get_hourly":
      return hourly() as T;
    case "get_models":
      return models(filtered(args)) as T;
    case "set_model_display_name": {
      const agent = String(args?.agent ?? "");
      const rawModelId = String(args?.rawModelId ?? "");
      const available = models(DAILY).some((model) =>
        model.sources.some((source) =>
          source.agent === agent && source.rawModelId === rawModelId,
        ),
      );
      if (!available) throw new Error("This source model is no longer available. Refresh the model list.");
      const normalized = normalizeModelDisplayName(String(args?.displayName ?? ""));
      const nextNames = structuredClone(savedModelDisplayNames());
      const sourceNames = nextNames[agent] ?? {};
      if (normalized) {
        sourceNames[rawModelId] = normalized;
        nextNames[agent] = sourceNames;
      } else {
        delete sourceNames[rawModelId];
        if (Object.keys(sourceNames).length === 0) delete nextNames[agent];
      }
      localStorage.setItem(MODEL_DISPLAY_NAMES_STORAGE_KEY, JSON.stringify(nextNames));
      return normalized as T;
    }
    case "get_sessions": {
      const params = args as (QueryParams & { limit?: number }) | undefined;
      return sessions(params).slice(0, params?.limit ?? 200) as T;
    }
    case "get_sessions_page":
      return sessionsPage(args as SessionsPageQuery | undefined) as T;
    case "get_projects": {
      const metric = args?.sortBy ?? "cost";
      if (!isPrimaryMetric(metric)) throw new Error("Invalid project sort metric");
      return rankProjects(projects(filtered(args)), metric, Number(args?.limit ?? 20)) as T;
    }
    case "get_blocks":
      return blocks(args) as T;
    case "get_active_block":
      return pickActiveBlock(blocks({ ...args, sinceMs: blockLookbackSinceMs() })) as T;
    case "get_sources":
      return sources() as T;
    case "choose_source_dir":
      return (window.prompt("Directory path") || null) as T;
    case "validate_source_dir":
      if (!String(args?.path ?? "").trim()) throw new Error("Choose a directory");
      return 0 as T;
    case "add_source_dir": {
      const agent = String(args?.agent ?? "");
      const path = String(args?.path ?? "");
      mockSourceDirs[agent] = [...new Set([...(mockSourceDirs[agent] ?? []), path])];
      return undefined as T;
    }
    case "remove_source_dir": {
      const agent = String(args?.agent ?? "");
      mockSourceDirs[agent] = (mockSourceDirs[agent] ?? []).filter((path) => path !== args?.path);
      return undefined as T;
    }
    case "get_qoder_cn_recording":
      return qoderCnRecording as T;
    case "set_qoder_cn_recording":
      qoderCnRecording = args?.enabled === true;
      return undefined as T;
    case "get_session_models":
      return sessionModels(args) as T;
    case "get_tray_mode":
      return trayMode as T;
    case "set_tray_mode":
      trayMode = (args?.mode as string) ?? "cost";
      return undefined as T;
    case "show_main_window":
      return undefined as T;
    case "get_notch_info":
      // 14" MacBook Pro numbers: 1512×982 logical, ~200px notch, 38px bar.
      return {
        hasNotch: true,
        notchWidth: 200,
        barHeight: 38,
        screenWidth: 1512,
      } as T;
    case "get_notch_enabled":
      return notchEnabled as T;
    case "set_notch_enabled":
      notchEnabled = Boolean(args?.enabled);
      return undefined as T;
    case "notch_resize":
      return undefined as T;
    case "get_cost_mode":
      return costMode as T;
    case "set_cost_mode": {
      const mode = args?.mode;
      if (mode !== "auto" && mode !== "calculate" && mode !== "display") {
        throw new Error(`set_cost_mode: invalid mode ${String(mode)}`);
      }
      costMode = mode;
      return undefined as T;
    }
    case "get_pricing_status":
      return { ...pricing } as T;
    case "get_budget_state": {
      const usage = mockBudgetUsage();
      return [{ budgets: structuredClone(mockBudgets), notices: structuredClone(mockBudgetNotices) }, usage] as T;
    }
    case "save_budgets": {
      const nextBudgets = args?.budgets as Budget[];
      for (const budget of nextBudgets) {
        const previous = mockBudgets.find((item) => item.id === budget.id);
        const changed = previous ? previous.agent !== budget.agent || previous.period !== budget.period
          || previous.metric !== budget.metric || previous.limit !== budget.limit : mockBudgetRevisions.has(budget.id);
        mockBudgetRevisions.set(budget.id, (mockBudgetRevisions.get(budget.id) ?? 0) + (changed ? 1 : 0));
      }
      mockBudgets = structuredClone(nextBudgets);
      return undefined as T;
    }
    case "mark_budget_notices_read":
      mockBudgetNotices = mockBudgetNotices.map((notice) => ({ ...notice, read: true }));
      return undefined as T;
    case "get_price_rules":
      return structuredClone(mockPriceRules) as T;
    case "preview_price_rules":
      return { affectedRequests: 0, previousCost: 0, calculatedCost: 0 } as T;
    case "save_price_rules":
      mockPriceRules = structuredClone(args?.rules as PriceRule[]);
      return { affectedRequests: 0, previousCost: 0, calculatedCost: 0 } as T;
    case "refresh_pricing":
      // Slow like the real network fetch, so the spinner is visible.
      pricing = { ...pricing, refreshing: true };
      await new Promise((r) => setTimeout(r, 1200));
      pricing = {
        ...pricing,
        source: "online",
        fetchedAtMs: Date.now(),
        modelCount: 1921,
        lastError: null,
        refreshing: false,
      };
      return { ...pricing } as T;
    case "set_language":
      return undefined as T;
    default:
      throw new Error(`mockInvoke: unhandled command ${cmd}`);
  }
}
