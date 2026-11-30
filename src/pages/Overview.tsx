import { LiveTokenRate } from "@/components/LiveTokenRate";
import { usePrimaryMetric } from "@/lib/primaryMetric";
import { primaryMetricValue } from "@/lib/primaryMetricValue";
import { useTokenFormatter } from "@/lib/tokenUnits";
import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  Bot,
  Coins,
  DollarSign,
  FolderGit2,
  MessageSquare,
} from "lucide-react";
import {
  api,
  type AgentBreakdown,
  type DailyRow,
  type ModelRow,
  type Overview as OverviewData,
  type ProjectRow,
  type QueryParams,
} from "@/lib/api";
import {
  agentColor,
  agentLabel,
  formatCost,
  formatNumber,
} from "@/lib/format";
import { startOfMonth } from "@/lib/dates";
import { useI18n } from "@/lib/i18n";
import { modelDistribution } from "@/lib/modelDistribution";
import { useModelDisplayNameRevision } from "@/lib/useModelDisplayNames";
import { useSubscriptions } from "@/lib/subscriptions";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { LoadError } from "@/components/LoadError";
import { StatCard } from "@/components/StatCard";
import { RoiCard } from "@/components/RoiCard";
import { CostTrendChart, DistributionPie } from "@/components/charts";

interface OverviewLoad {
  /** Which query these rows answer (see `queryKey`). */
  key: string;
  overview: OverviewData;
  daily: DailyRow[];
  models: ModelRow[];
  projects: ProjectRow[];
}

export function OverviewPage({
  params,
  refreshKey,
  hourly,
  onProjects,
}: {
  params: QueryParams;
  refreshKey: number;
  hourly: boolean;
  onProjects: (project: string | null) => void;
}) {
  const { t } = useI18n();
  const formatTokens = useTokenFormatter();
  const { metric, ready: metricReady } = usePrimaryMetric();
  const [displayNameRevision] = useModelDisplayNameRevision();
  const tokenFirst = metric === "tokens";
  const formatMetric = tokenFirst ? (value: number) => `${formatTokens(value)} ${t("unit.tok")}` : formatCost;
  const { subscriptions } = useSubscriptions();
  const hasSubs = subscriptions.length > 0;
  const [loaded, setLoaded] = useState<OverviewLoad | null>(null);
  const [errorKey, setErrorKey] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [monthByAgent, setMonthByAgent] = useState<AgentBreakdown[] | null>(
    null,
  );
  const [roiError, setRoiError] = useState(false);
  const [roiAttempt, setRoiAttempt] = useState(0);

  // ROI always reflects this calendar month at API prices, independent of
  // the page's range/cost-mode selector. Only fetched when there are
  // subscriptions to price against. The month bound is computed per fetch.
  useEffect(() => {
    if (!hasSubs) return;
    let cancelled = false;
    setRoiError(false);
    api
      .getOverview({ sinceMs: startOfMonth(), costMode: "calculate" })
      .then((o) => !cancelled && setMonthByAgent(o.byAgent))
      .catch((e) => {
        console.error("ROI query failed:", e);
        if (!cancelled) setRoiError(true);
      });
    return () => {
      cancelled = true;
    };
  }, [hasSubs, refreshKey, roiAttempt]);

  // Results are tagged with the query they answer: after a range switch
  // the previous range's numbers are never shown under the new button.
  const queryKey = `${hourly}|${params.sinceMs}|${params.untilMs}|${params.costMode}|${metric}|${displayNameRevision}`;

  useEffect(() => {
    if (!metricReady) return;
    let cancelled = false;
    setErrorKey(null);
    Promise.all([
      api.getOverview(params),
      hourly ? api.getHourly(params) : api.getDaily(params),
      api.getModels(params),
      api.getProjects({ ...params, limit: 6, sortBy: metric }),
    ])
      .then(([overview, daily, models, projects]) => {
        if (cancelled) return;
        setLoaded({ key: queryKey, overview, daily, models, projects });
      })
      .catch((e) => {
        console.error("overview query failed:", e);
        if (!cancelled) setErrorKey(queryKey);
      });
    return () => {
      cancelled = true;
    };
  }, [queryKey, metricReady, refreshKey, attempt]);

  const current = loaded?.key === queryKey ? loaded : null;

  // Stable references so DistributionPie's internal memo isn't defeated
  // by a fresh array on every unrelated re-render.
  const other = t("chart.other");
  const modelPie = useMemo(
    () => modelDistribution(current?.models.flatMap((model) => model.sources) ?? [], metric, other, 6),
    [current, other, metric],
  );
  const agentPie = useMemo(
    () =>
      (current?.overview.byAgent ?? []).map((agent) => ({
        key: agent.agent,
        name: agentLabel(agent.agent),
        value: primaryMetricValue(agent, metric),
        color: agentColor(agent.agent),
      })).filter((agent) => agent.value > 0),
    [current, metric],
  );

  if (errorKey === queryKey) {
    return <LoadError onRetry={() => setAttempt((a) => a + 1)} />;
  }
  if (!current || !metricReady) {
    return (
      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        {Array.from({ length: 8 }).map((_, i) => (
          <Skeleton key={i} className="h-28" />
        ))}
      </div>
    );
  }

  const { overview, daily, projects } = current;
  const tot = overview.totals;

  return (
    <div className="space-y-4">
      <LiveTokenRate />
      {!tokenFirst && (<RoiCard
        monthByAgent={monthByAgent}
        failed={roiError}
        onRetry={() => setRoiAttempt((a) => a + 1)}
      />
      )}

      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        <StatCard
          title={t(tokenFirst ? "overview.totalTokens" : "overview.totalCost")}
          value={tokenFirst ? formatTokens(tot.totalTokens) : formatCost(tot.cost)}
          exactValue={tokenFirst ? formatNumber(tot.totalTokens) : undefined}
          sub={tokenFirst ? `${t("overview.totalCost")}: ${formatCost(tot.cost)}` : `${t("overview.totalTokens")}: ${formatTokens(tot.totalTokens)} ${t("unit.tok")}`}
          icon={tokenFirst ? Coins : DollarSign}
          tone={tokenFirst ? undefined : "cost"}
        />
        <StatCard
          title={t(tokenFirst ? "overview.totalCost" : "overview.totalTokens")}
          value={tokenFirst ? formatCost(tot.cost) : formatTokens(tot.totalTokens)}
          exactValue={tokenFirst ? undefined : formatNumber(tot.totalTokens)}
          sub={tokenFirst ? t("overview.activeDays", { n: tot.activeDays }) : t("overview.inOut", {
            in: formatTokens(tot.inputTokens),
            out: formatTokens(tot.outputTokens),
          })}
          icon={tokenFirst ? DollarSign : Coins}
          tone={tokenFirst ? "cost" : undefined}
        />
        <StatCard
          title={t("overview.requests")}
          value={formatNumber(tot.requests)}
          sub={t("overview.cacheRead", {
            n: formatTokens(tot.cacheReadTokens),
          })}
          icon={MessageSquare}
        />
        <StatCard
          title={t("overview.sessions")}
          value={formatNumber(tot.sessions)}
          sub={t("overview.agents", { n: overview.byAgent.length })}
          icon={Activity}
        />
      </div>

      {tokenFirst && (<RoiCard
        monthByAgent={monthByAgent}
        failed={roiError}
        onRetry={() => setRoiAttempt((a) => a + 1)}
      />
      )}

      <Card>
        <CardHeader>
          <CardTitle>{t(tokenFirst ? "overview.tokenTrend" : "overview.costTrend")}</CardTitle>
        </CardHeader>
        <CardContent>
          {daily.length > 0 ? (
            <CostTrendChart
              rows={daily}
              metric={metric}
              granularity={hourly ? "hour" : "day"}
            />
          ) : (
            <EmptyHint />
          )}
        </CardContent>
      </Card>

      <div className="grid gap-4 lg:grid-cols-2">
        <Card>
          <CardHeader className="flex-row items-center justify-between space-y-0">
            <CardTitle>{t(tokenFirst ? "overview.tokensByModel" : "overview.costByModel")}</CardTitle>
            <Bot className="h-4 w-4 text-muted-foreground" />
          </CardHeader>
          <CardContent>
            {modelPie.length > 0 ? (
              <DistributionPie data={modelPie} valueFormatter={formatMetric} />
            ) : (
              <EmptyHint />
            )}
          </CardContent>
        </Card>
        <Card>
          <CardHeader className="flex-row items-center justify-between space-y-0">
            <CardTitle>{t(tokenFirst ? "overview.tokensByAgent" : "overview.costByAgent")}</CardTitle>
            <Bot className="h-4 w-4 text-muted-foreground" />
          </CardHeader>
          <CardContent>
            {agentPie.length > 0 ? (
              <DistributionPie data={agentPie} valueFormatter={formatMetric} />
            ) : (
              <EmptyHint />
            )}
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader className="flex-row items-center justify-between space-y-0">
          <CardTitle>{t("overview.topProjects")}</CardTitle>
          <button type="button" onClick={() => onProjects(null)} className="flex items-center gap-1 text-xs text-primary hover:underline">
            {t("projects.viewAll")} <FolderGit2 className="h-4 w-4" />
          </button>
        </CardHeader>
        <CardContent className="space-y-3">
          {projects.length === 0 && <EmptyHint />}
          {projects.map((project) => {
            const maximum = primaryMetricValue(projects[0], metric);
            const value = primaryMetricValue(project, metric);
            return (
              <div key={project.project} className="space-y-1">
                <div className="flex flex-wrap items-center justify-between gap-y-1 text-sm">
                  <button type="button" title={project.project || t("projects.unassigned")} onClick={() => onProjects(project.project)} className="min-w-0 max-w-full flex-1 truncate text-left font-medium hover:text-primary hover:underline focus-visible:outline-2 focus-visible:outline-ring">
                    {project.project || t("projects.unassigned")}
                  </button>
                  <span className="ml-3 shrink-0 tabular-nums text-muted-foreground">
                    {tokenFirst
                      ? `${formatTokens(project.totalTokens)} ${t("unit.tok")} · ${formatCost(project.cost)} · ${t("overview.projectSessions", { n: project.sessions })}`
                      : t("overview.projectStats", {
                        cost: formatCost(project.cost),
                        tokens: formatTokens(project.totalTokens),
                        sessions: project.sessions,
                      })}
                  </span>
                </div>
                <div className="h-1.5 overflow-hidden rounded-full bg-muted">
                  <div
                    className="h-full rounded-full bg-primary"
                    style={{ width: `${maximum > 0 ? (value / maximum) * 100 : 0}%` }}
                  />
                </div>
              </div>
            );
          })}
        </CardContent>
      </Card>
    </div>
  );
}

function EmptyHint() {
  const { t } = useI18n();
  return (
    <div className="flex h-40 items-center justify-center text-sm text-muted-foreground">
      {t("common.empty")}
    </div>
  );
}
