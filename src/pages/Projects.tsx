import { useEffect, useMemo, useRef, useState } from "react";
import { Activity, Coins, DollarSign, MessageSquare } from "lucide-react";
import { api, type DailyRow, type QueryParams, type ReportRequest, type ReportRow } from "@/lib/api";
import { agentLabel, formatCost, formatDateTime, formatNumber } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { useTokenFormatter } from "@/lib/tokenUnits";
import { reportModelDisplayName } from "@/lib/modelDisplayNames";
import { projectListExportRequest, projectReportRequest, sortedProjectRows } from "@/lib/projectReports";
import { CostTrendChart, TokenTrendChart } from "@/components/charts";
import { LoadError } from "@/components/LoadError";
import { ReportExport } from "@/components/ReportExport";
import { StatCard } from "@/components/StatCard";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";

type SessionSelection = { project: string; agent: string; sessionId: string };
const PAGE_SIZE = 20;

function useReport(request: ReportRequest | null, refreshKey: number) {
  const key = request ? JSON.stringify(request) : "";
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{ key: string; rows: ReportRow[] | null }>();
  useEffect(() => {
    if (!key) return;
    let cancelled = false;
    api.getUsageReport(JSON.parse(key) as ReportRequest)
      .then((report) => { if (!cancelled) setResult({ key, rows: report.rows }); })
      .catch((error) => {
        console.error("project report failed:", error);
        if (!cancelled) setResult({ key, rows: null });
      });
    return () => { cancelled = true; };
  }, [key, refreshKey, attempt]);
  return { rows: result?.key === key ? result.rows : undefined, retry: () => setAttempt((value) => value + 1) };
}

export function ProjectsPage({ params, refreshKey, selectedProject, onSelectProject }: {
  params: QueryParams;
  refreshKey: number;
  selectedProject: string | null;
  onSelectProject: (project: string | null) => void;
}) {
  const { t } = useI18n();
  const formatTokens = useTokenFormatter();
  const [agent, setAgent] = useState("");
  const [agents, setAgents] = useState<string[]>([]);
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(0);
  const [session, setSession] = useState<SessionSelection | null>(null);
  const sessionDetailRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let cancelled = false;
    api.getSources().then((sources) => {
      if (!cancelled) setAgents([...new Set(sources.map((source) => source.agent))].sort());
    }).catch((error) => console.error("project agents failed:", error));
    return () => { cancelled = true; };
  }, [refreshKey]);

  const listRequest = projectReportRequest("projects", params, agent, null);
  const request = (kind: ReportRequest["kind"]): ReportRequest | null =>
    selectedProject !== null ? projectReportRequest(kind, params, agent, selectedProject) : null;
  const list = useReport(selectedProject === null ? listRequest : null, refreshKey);
  const totals = useReport(request("projects"), refreshKey);
  const trends = useReport(request("trends"), refreshKey);
  const models = useReport(request("models"), refreshKey);
  const sessions = useReport(request("sessions"), refreshKey);
  const activeSession = session?.project === selectedProject && (!agent || session.agent === agent) ? session : null;
  useEffect(() => {
    if (activeSession) sessionDetailRef.current?.scrollIntoView({ block: "start" });
  }, [activeSession]);
  const sessionRequest: ReportRequest | null = selectedProject !== null && activeSession
    ? projectReportRequest("models", params, activeSession.agent, selectedProject, activeSession.sessionId)
    : null;
  const sessionModels = useReport(sessionRequest, refreshKey);
  const unassigned = t("projects.unassigned");
  const sorted = useMemo(() => sortedProjectRows(list.rows ?? [], search, unassigned), [list.rows, search, unassigned]);
  const totalPages = Math.max(1, Math.ceil(sorted.length / PAGE_SIZE));
  const currentPage = Math.min(page, totalPages - 1);
  const daily: DailyRow[] = (trends.rows ?? []).map((row) => ({
    date: row.period ?? "", agent: agent || t("projects.allAgents"), cost: row.costUsd,
    inputTokens: row.inputTokens, outputTokens: row.outputTokens,
    cacheCreationTokens: row.cacheCreation5m + row.cacheCreation1h,
    cacheReadTokens: row.cacheReadTokens, totalTokens: row.totalTokens, requests: row.requests,
  }));
  const summary = totals.rows?.[0];
  const reportState = (report: ReturnType<typeof useReport>) =>
    report.rows === undefined ? <Skeleton className="h-24" /> : report.rows === null
      ? <LoadError onRetry={report.retry} /> : null;

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        {selectedProject === null ? <h2 className="text-lg font-semibold">{t("projects.nav")}</h2> : (
          <div className="flex min-w-0 items-center gap-3">
            <Button variant="outline" size="sm" onClick={() => onSelectProject(null)}>{t("projects.back")}</Button>
            <h2 className="truncate text-lg font-semibold" title={selectedProject}>{selectedProject || t("projects.unassigned")}</h2>
          </div>
        )}
        <label className="flex items-center gap-2 text-sm">
          <span>{t("th.agent")}</span>
          <select value={agent} onChange={(event) => { setAgent(event.target.value); setPage(0); }}
            className="h-8 rounded-lg border border-border bg-background px-2 text-sm">
            <option value="">{t("projects.allAgents")}</option>
            {agents.map((value) => <option key={value} value={value}>{agentLabel(value)}</option>)}
          </select>
        </label>
      </div>
      {selectedProject === null ? (
        <Card>
          <CardHeader className="flex flex-wrap flex-row items-center justify-between gap-3">
            <input value={search} onChange={(event) => { setSearch(event.target.value); setPage(0); }}
              placeholder={t("projects.search")} aria-label={t("projects.search")}
              className="h-8 w-56 rounded-lg border border-border bg-transparent px-3 text-sm outline-none focus:border-primary" />
            <div className="space-y-1">
              <ReportExport request={projectListExportRequest(listRequest, search, sorted)} />
            </div>
          </CardHeader>
          <CardContent>
            {reportState(list)}
            {list.rows && (sorted.length === 0 ? <p className="py-8 text-center text-sm text-muted-foreground">{t("common.empty")}</p> : (
              <>
                <Table>
                  <TableHeader><TableRow>
                    <TableHead>{t("th.project")}</TableHead><TableHead className="text-right">{t("overview.sessions")}</TableHead>
                    <TableHead className="text-right">{t("th.requests")}</TableHead><TableHead className="text-right">{t("th.tokens")}</TableHead><TableHead className="text-right">{t("th.cost")}</TableHead>
                  </TableRow></TableHeader>
                  <TableBody>{sorted.slice(currentPage * PAGE_SIZE, (currentPage + 1) * PAGE_SIZE).map((row) => (
                    <TableRow key={row.project ?? ""}>
                      <TableCell><button type="button" onClick={() => { setSession(null); onSelectProject(row.project ?? ""); }}
                        title={row.project || t("projects.unassigned")}
                        className="block max-w-64 truncate text-left font-medium hover:text-primary hover:underline focus-visible:outline-2 focus-visible:outline-ring">
                        {row.project || t("projects.unassigned")}
                      </button></TableCell>
                      <TableCell className="text-right">{formatNumber(row.sessions)}</TableCell><TableCell className="text-right">{formatNumber(row.requests)}</TableCell>
                      <TableCell className="text-right" title={formatNumber(row.totalTokens)}>{formatTokens(row.totalTokens)}</TableCell>
                      <TableCell className="text-right">{formatCost(row.costUsd)}</TableCell>
                    </TableRow>
                  ))}</TableBody>
                </Table>
                <div className="flex items-center justify-center gap-3 pt-4">
                  <Button variant="outline" size="sm" disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>{t("projects.previous")}</Button>
                  <span className="text-sm text-muted-foreground">{t("projects.page", { page: currentPage + 1, total: totalPages })}</span>
                  <Button variant="outline" size="sm" disabled={currentPage + 1 >= totalPages} onClick={() => setPage(currentPage + 1)}>{t("projects.next")}</Button>
                </div>
              </>
            ))}
          </CardContent>
        </Card>
      ) : (
        <>
          {reportState(totals)}
          {totals.rows && (summary ? <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
            <StatCard title={t("overview.totalCost")} value={formatCost(summary.costUsd)} icon={DollarSign} tone="cost" />
            <StatCard title={t("overview.totalTokens")} value={formatTokens(summary.totalTokens)} exactValue={formatNumber(summary.totalTokens)} icon={Coins} />
            <StatCard title={t("overview.requests")} value={formatNumber(summary.requests)} icon={MessageSquare} />
            <StatCard title={t("overview.sessions")} value={formatNumber(summary.sessions)} icon={Activity} />
          </div> : <p className="text-sm text-muted-foreground">{t("common.empty")}</p>)}
          <Card><CardHeader className="flex flex-wrap flex-row items-center justify-between gap-3"><CardTitle>{t("projects.trend")}</CardTitle>
            {request("trends") && <ReportExport request={request("trends")!} />}</CardHeader>
            <CardContent>{reportState(trends)}{trends.rows && (daily.length ? <CostTrendChart rows={daily} granularity="day" /> : <p>{t("common.empty")}</p>)}</CardContent></Card>
          <Card><CardHeader><CardTitle>{t("projects.tokenTrend")}</CardTitle></CardHeader>
            <CardContent>{trends.rows && (daily.length ? <TokenTrendChart rows={daily} granularity="day" /> : <p>{t("common.empty")}</p>)}</CardContent></Card>
          <ReportTable title={t("projects.models")} report={models} request={request("models")!} />
          <Card><CardHeader className="flex flex-wrap flex-row items-center justify-between gap-3"><CardTitle>{t("projects.sessions")}</CardTitle>
            <ReportExport request={request("sessions")!} /></CardHeader><CardContent>
            {reportState(sessions)}
            {sessions.rows && (sessions.rows.length ? <Table><TableHeader><TableRow>
              <TableHead>{t("projects.sessions")}</TableHead><TableHead>{t("th.agent")}</TableHead><TableHead>{t("th.lastActivity")}</TableHead>
              <TableHead className="text-right">{t("th.requests")}</TableHead><TableHead className="text-right">{t("th.tokens")}</TableHead><TableHead className="text-right">{t("th.cost")}</TableHead>
            </TableRow></TableHeader><TableBody>{sessions.rows.map((row) => <TableRow key={JSON.stringify([row.agent, row.sessionId])}>
              <TableCell><button type="button" className="max-w-48 truncate text-left font-medium hover:text-primary hover:underline focus-visible:outline-2 focus-visible:outline-ring"
                title={row.sessionId ?? undefined}
                onClick={() => setSession({ project: selectedProject, agent: row.agent ?? "", sessionId: row.sessionId ?? "" })}>{row.sessionId}</button></TableCell>
              <TableCell>{agentLabel(row.agent ?? "")}</TableCell><TableCell>{formatDateTime(row.lastTs)}</TableCell><TableCell className="text-right">{formatNumber(row.requests)}</TableCell>
              <TableCell className="text-right">{formatTokens(row.totalTokens)}</TableCell><TableCell className="text-right">{formatCost(row.costUsd)}</TableCell>
            </TableRow>)}</TableBody></Table> : <p className="py-4 text-sm text-muted-foreground">{t("common.empty")}</p>)}
          </CardContent></Card>
          {activeSession && sessionRequest && <div ref={sessionDetailRef}><ReportTable title={`${t("projects.sessionModels")} · ${activeSession.sessionId}`} report={sessionModels}
            request={sessionRequest} onClose={() => setSession(null)} /></div>}
        </>
      )}
    </div>
  );
}

function ReportTable({ title, report, request, onClose }: {
  title: string;
  report: ReturnType<typeof useReport>;
  request: ReportRequest;
  onClose?: () => void;
}) {
  const { t } = useI18n();
  const formatTokens = useTokenFormatter();
  return <Card><CardHeader className="flex flex-wrap flex-row items-center justify-between gap-3">
    <CardTitle className="break-all">{title}</CardTitle><div className="flex flex-wrap gap-2"><ReportExport request={request} />
      {onClose && <Button variant="outline" size="sm" onClick={onClose}>{t("projects.closeSession")}</Button>}</div>
  </CardHeader><CardContent>
    {report.rows === undefined ? <Skeleton className="h-24" /> : report.rows === null ? <LoadError onRetry={report.retry} />
      : report.rows.length === 0 ? <p className="py-4 text-sm text-muted-foreground">{t("common.empty")}</p>
      : <Table><TableHeader><TableRow><TableHead>{t("th.model")}</TableHead><TableHead className="text-right">{t("th.requests")}</TableHead>
        <TableHead className="text-right">{t("th.tokens")}</TableHead><TableHead className="text-right">{t("th.cost")}</TableHead></TableRow></TableHeader>
        <TableBody>{[...report.rows].sort((left, right) => right.costUsd - left.costUsd).map((row) => <TableRow key={row.model}>
          <TableCell><ReportModelCell row={row} /></TableCell><TableCell className="text-right">{formatNumber(row.requests)}</TableCell>
          <TableCell className="text-right" title={formatNumber(row.totalTokens)}>{formatTokens(row.totalTokens)}</TableCell><TableCell className="text-right">{formatCost(row.costUsd)}</TableCell>
        </TableRow>)}</TableBody></Table>}
  </CardContent></Card>;
}

function ReportModelCell({ row }: { row: ReportRow }) {
  const displayName = reportModelDisplayName(row.model, row.modelMappings);
  return (
    <div className="max-w-80 space-y-1">
      <div className="break-all font-medium">{displayName}</div>
      {row.model && displayName !== row.model && (
        <div className="break-all font-mono text-xs text-muted-foreground">{row.model}</div>
      )}
      {row.modelMappings.length > 0 && (
        <div className="flex flex-wrap gap-x-2 gap-y-1 text-xs text-muted-foreground">
          {row.modelMappings.map((mapping) => (
            <span
              key={JSON.stringify([mapping.agent, mapping.rawModelId])}
              className="min-w-0 max-w-full break-all"
              title={`${mapping.displayName ?? mapping.rawModelId}\n${mapping.rawModelId}`}
            >
              {agentLabel(mapping.agent)}: {mapping.displayName ?? mapping.rawModelId}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}
