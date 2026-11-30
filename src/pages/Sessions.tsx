import { useTokenFormatter } from "@/lib/tokenUnits";
import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, ChevronRight, Search } from "lucide-react";
import {
  api,
  type ModelRow,
  type QueryParams,
  type SessionRow,
  type SessionsPageData,
} from "@/lib/api";
import {
  agentLabel,
  formatCost,
  formatDateTime,
  formatNumber,
  shortModelName,
} from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { sessionDetailKey } from "@/lib/sessionDetail";
import { cn } from "@/lib/utils";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Skeleton } from "@/components/ui/skeleton";
import { Button } from "@/components/ui/button";
import { LoadError } from "@/components/LoadError";
import { UnpricedBadge } from "@/components/UnpricedBadge";
import { ReportExport } from "@/components/ReportExport";
import { useModelDisplayNameRevision } from "@/lib/useModelDisplayNames";

/** Per-session model rows, or "error" when that query failed. */
type Detail = ModelRow[] | "error";

type SessionIdentity = Pick<SessionRow, "agent" | "sessionId">;
const sessionKey = (s: SessionIdentity) => JSON.stringify([s.agent, s.sessionId]);
const PAGE_SIZE = 50;

const AGENT_BADGE: Record<string, "warning" | "success" | "info"> = {
  "claude-code": "warning",
  codex: "success",
  kimi: "info",
};

export function SessionsPage({
  params,
  refreshKey,
}: {
  params: QueryParams;
  refreshKey: number;
}) {
  const { t } = useI18n();
  const [displayNameRevision] = useModelDisplayNameRevision();
  const [attempt, setAttempt] = useState(0);
  const [search, setSearch] = useState("");
  const [querySearch, setQuerySearch] = useState("");
  const [agentFilter, setAgentFilter] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<SessionIdentity | null>(null);
  const { sinceMs, untilMs, costMode } = params;

  const detailScope = useMemo(
    () => ({ params: { sinceMs, untilMs, costMode }, refreshKey, displayNameRevision }),
    [sinceMs, untilMs, costMode, refreshKey, displayNameRevision],
  );
  const [detailCache, setDetailCache] = useState<{
    scope: typeof detailScope;
    entries: Record<string, Detail>;
  }>({ scope: detailScope, entries: {} });
  const detailKey = expanded
    ? sessionDetailKey({ ...expanded, ...detailScope.params, refreshKey })
    : null;
  const detail = detailKey && detailCache.scope === detailScope
    ? detailCache.entries[detailKey]
    : undefined;

  useEffect(() => {
    setDetailCache((cache) => cache.scope === detailScope
      ? cache
      : { scope: detailScope, entries: {} });
  }, [detailScope]);

  useEffect(() => {
    if (!expanded || !detailKey || detail !== undefined) return;
    const { agent, sessionId } = expanded;
    let cancelled = false;
    const saveDetail = (result: Detail) => {
      if (cancelled) return;
      setDetailCache((cache) => cache.scope === detailScope
        ? { ...cache, entries: { ...cache.entries, [detailKey]: result } }
        : cache);
    };
    api
      .getSessionModels(agent, sessionId, detailScope.params)
      .then(saveDetail)
      .catch((e) => {
        if (!cancelled) console.error("session detail failed:", e);
        saveDetail("error");
      });
    return () => {
      cancelled = true;
    };
  }, [expanded, detail, detailKey, detailScope]);

  const retryDetail = () => {
    if (!detailKey) return;
    setDetailCache((cache) => {
      if (cache.scope !== detailScope) return cache;
      const entries = { ...cache.entries };
      delete entries[detailKey];
      return { ...cache, entries };
    });
  };

  useEffect(() => {
    const timer = window.setTimeout(() => setQuerySearch(search.trim()), 200);
    return () => window.clearTimeout(timer);
  }, [search]);

  const query = useMemo(
    () => ({
      args: {
        ...detailScope.params,
        search: querySearch || undefined,
        agent: agentFilter ?? undefined,
        limit: PAGE_SIZE,
      },
      dateKey: JSON.stringify([sinceMs, untilMs]),
    }),
    [detailScope, querySearch, agentFilter, sinceMs, untilMs, attempt],
  );
  const [agentOptions, setAgentOptions] = useState<{ dateKey: string; agents: string[] }>();
  const [result, setResult] = useState<{
    query: typeof query;
    page: SessionsPageData | null;
    more: "loading" | "error" | null;
  }>();
  const current = result?.query === query ? result : undefined;
  const page = current?.page;
  const agents = agentOptions?.dateKey === query.dateKey ? agentOptions.agents : [];

  useEffect(() => {
    let cancelled = false;
    api
      .getSessionsPage(query.args)
      .then((next) => {
        if (cancelled) return;
        setAgentOptions({ dateKey: query.dateKey, agents: next.agents });
        setResult({ query, page: next, more: null });
      })
      .catch((error) => {
        if (cancelled) return;
        console.error("sessions query failed:", error);
        setResult({ query, page: null, more: null });
      });
    return () => {
      cancelled = true;
    };
  }, [query]);

  const loadMore = () => {
    if (!page?.nextCursor || current?.more === "loading") return;
    const loading = { query, page, more: "loading" } as const;
    setResult(loading);
    api
      .getSessionsPage({ ...query.args, cursor: page.nextCursor })
      .then((next) => {
        setResult((state) => state === loading ? {
          query,
          page: { ...next, rows: [...page.rows, ...next.rows] },
          more: null,
        } : state);
      })
      .catch((error) => {
        console.error("sessions page failed:", error);
        setResult((state) => state === loading ? { ...loading, more: "error" } : state);
      });
  };

  const toggleExpand = (s: SessionRow) => {
    const { agent, sessionId } = s;
    setExpanded((cur) => cur?.agent === agent && cur.sessionId === sessionId
      ? null
      : { agent, sessionId });
  };
  const expandedKey = expanded && sessionKey(expanded);

  return (
    <Card>
      <CardHeader className="gap-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <CardTitle>
            {t("sessions.title")}{" "}
            {page && <span className="text-xs font-normal">({formatNumber(page.total)})</span>}
          </CardTitle>
          <div className="flex flex-wrap items-center gap-2">
            <ReportExport request={{ kind: "sessions", query: {
              ...detailScope.params, search: querySearch || undefined, agent: agentFilter ?? undefined,
            }, granularity: "day" }} />
            {/* Agent filter */}
            <div className="flex rounded-lg border border-border p-0.5">
              <button
                type="button"
                onClick={() => setAgentFilter(null)}
                aria-pressed={agentFilter === null}
                className={cn(
                  "rounded-md px-3 py-1 text-xs font-medium transition-colors",
                  agentFilter === null
                    ? "bg-primary/10 text-primary"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {t("sessions.allAgents")}
              </button>
              {agents.map((a) => (
                <button
                  key={a}
                  type="button"
                  onClick={() => setAgentFilter(a)}
                  aria-pressed={agentFilter === a}
                  className={cn(
                    "rounded-md px-3 py-1 text-xs font-medium transition-colors",
                    agentFilter === a
                      ? "bg-primary/10 text-primary"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  {agentLabel(a)}
                </button>
              ))}
            </div>
            {/* Search */}
            <div className="relative">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
              <input
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder={t("sessions.search")}
                aria-label={t("sessions.search")}
                className="h-8 w-56 rounded-lg border border-border bg-transparent pl-8 pr-3 text-xs outline-none transition-colors focus:border-primary"
              />
            </div>
          </div>
        </div>
      </CardHeader>
      <CardContent className="p-0" aria-busy={!current || current.more === "loading"}>
        {page ? (
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead className="w-8" />
                <TableHead>{t("th.project")}</TableHead>
                <TableHead>{t("th.agent")}</TableHead>
                <TableHead>{t("th.models")}</TableHead>
                <TableHead>{t("th.lastActivity")}</TableHead>
                <TableHead className="text-right">{t("th.requests")}</TableHead>
                <TableHead className="text-right">{t("th.tokens")}</TableHead>
                <TableHead className="text-right">{t("th.cost")}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {page.rows.map((s) => {
                const key = sessionKey(s);
                const isOpen = expandedKey === key;
                return (
                  <SessionRowGroup
                    key={key}
                    session={s}
                    isOpen={isOpen}
                    detail={isOpen ? detail : undefined}
                    onToggle={() => toggleExpand(s)}
                    onRetry={retryDetail}
                  />
                );
              })}
            </TableBody>
          </Table>
        ) : current ? (
          <LoadError onRetry={() => setAttempt((a) => a + 1)} />
        ) : (
          <Skeleton className="h-80" />
        )}
        {page?.rows.length === 0 && (
          <div className="flex h-32 items-center justify-center text-sm text-muted-foreground">
            {t(querySearch || agentFilter ? "sessions.noMatches" : "sessions.empty")}
          </div>
        )}
        {page?.nextCursor && (
          <div className="flex items-center justify-center gap-3 border-t border-border p-3">
            {current?.more === "error" && (
              <span role="status" className="text-xs text-muted-foreground">
                {t("common.loadFailed")}
              </span>
            )}
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={loadMore}
              disabled={current?.more === "loading"}
            >
              {t(current?.more === "loading" ? "sessions.loading"
                : current?.more === "error" ? "common.retry" : "sessions.loadMore")}
            </Button>
          </div>
        )}
      </CardContent>
    </Card>
  );
}

function SessionRowGroup({
  session: s,
  isOpen,
  detail,
  onToggle,
  onRetry,
}: {
  session: SessionRow;
  isOpen: boolean;
  detail?: Detail;
  onToggle: () => void;
  onRetry: () => void;
}) {
  const { t } = useI18n();
  const formatTokens = useTokenFormatter();
  return (
    <>
      <TableRow
        onClick={onToggle}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onToggle();
          }
        }}
        tabIndex={0}
        aria-expanded={isOpen}
        className="cursor-pointer focus-visible:bg-accent/50 focus-visible:outline-none"
      >
        <TableCell className="pr-0">
          <ChevronRight
            className={cn(
              "h-3.5 w-3.5 text-muted-foreground transition-transform",
              isOpen && "rotate-90",
            )}
          />
        </TableCell>
        <TableCell>
          <div className="max-w-56">
            <div className="truncate font-medium" title={s.project}>{s.project}</div>
            <div className="truncate font-mono text-xs text-muted-foreground" title={s.sessionId}>
              {s.sessionId}
            </div>
          </div>
        </TableCell>
        <TableCell>
          <Badge variant={AGENT_BADGE[s.agent] ?? "default"} className="min-w-0 max-w-32" title={agentLabel(s.agent)}>
            <span className="truncate">{agentLabel(s.agent)}</span>
          </Badge>
        </TableCell>
        <TableCell className="max-w-44">
          <div className="flex min-w-0 max-w-44 flex-wrap gap-1">
            {s.models
              .split(",")
              .filter(Boolean)
              .map((m) => (
                <Badge key={m} variant="outline" className="min-w-0 max-w-full" title={m}>
                  <span className="truncate">{shortModelName(m)}</span>
                </Badge>
              ))}
          </div>
        </TableCell>
        <TableCell className="whitespace-nowrap text-muted-foreground">
          {formatDateTime(s.lastTs)}
        </TableCell>
        <TableCell className="text-right tabular-nums">
          {formatNumber(s.requests)}
        </TableCell>
        <TableCell className="text-right tabular-nums">
          <span title={formatNumber(s.totalTokens)}>{formatTokens(s.totalTokens)}</span>
        </TableCell>
        <TableCell className="text-right font-medium tabular-nums">
          {formatCost(s.cost)}
        </TableCell>
      </TableRow>
      {isOpen && (
        <TableRow className="hover:bg-transparent">
          <TableCell colSpan={8} className="bg-muted/30 p-0">
            {detail === "error" ? (
              <div className="flex items-center gap-3 px-10 py-3 text-xs text-muted-foreground">
                <AlertTriangle className="h-3.5 w-3.5" />
                {t("common.loadFailed")}
                <Button
                  variant="outline"
                  size="sm"
                  onClick={(e) => {
                    e.stopPropagation();
                    onRetry();
                  }}
                >
                  {t("common.retry")}
                </Button>
              </div>
            ) : detail ? (
              <table className="w-full text-xs">
                <thead>
                  <tr className="text-muted-foreground">
                    <th className="px-10 py-2 text-left font-medium uppercase tracking-wide">
                      {t("th.model")}
                    </th>
                    <th className="px-3 py-2 text-right font-medium uppercase tracking-wide">
                      {t("th.input")}
                    </th>
                    <th className="px-3 py-2 text-right font-medium uppercase tracking-wide">
                      {t("th.output")}
                    </th>
                    <th className="px-3 py-2 text-right font-medium uppercase tracking-wide">
                      {t("th.cacheWrite")}
                    </th>
                    <th className="px-3 py-2 text-right font-medium uppercase tracking-wide">
                      {t("th.cacheRead")}
                    </th>
                    <th className="px-3 py-2 text-right font-medium uppercase tracking-wide">
                      {t("th.requests")}
                    </th>
                    <th className="px-3 py-2 text-right font-medium uppercase tracking-wide">
                      {t("th.cost")}
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {detail.map((m) => (
                    <tr key={m.model} className="border-t border-border/50">
                      <td className="px-10 py-2 font-medium">
                        <span className="flex min-w-0 max-w-64 items-center gap-1.5">
                          <span className="truncate" title={`${m.displayName ?? m.model}\n${m.model}`}>{shortModelName(m.displayName ?? m.model)}</span>
                          {m.priced === false && <UnpricedBadge />}
                        </span>
                      </td>
                      <td className="px-3 py-2 text-right tabular-nums">
                        <span title={formatNumber(m.inputTokens)}>{formatTokens(m.inputTokens)}</span>
                      </td>
                      <td className="px-3 py-2 text-right tabular-nums">
                        <span title={formatNumber(m.outputTokens)}>{formatTokens(m.outputTokens)}</span>
                      </td>
                      <td className="px-3 py-2 text-right tabular-nums">
                        <span title={formatNumber(m.cacheCreationTokens)}>{formatTokens(m.cacheCreationTokens)}</span>
                      </td>
                      <td className="px-3 py-2 text-right tabular-nums">
                        <span title={formatNumber(m.cacheReadTokens)}>{formatTokens(m.cacheReadTokens)}</span>
                      </td>
                      <td className="px-3 py-2 text-right tabular-nums">
                        {formatNumber(m.requests)}
                      </td>
                      <td className="px-3 py-2 text-right font-medium tabular-nums">
                        {formatCost(m.cost)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <div className="px-10 py-3">
                <Skeleton className="h-8" />
              </div>
            )}
          </TableCell>
        </TableRow>
      )}
    </>
  );
}
