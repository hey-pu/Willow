import { useTokenFormatter } from "@/lib/tokenUnits";
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { Copy, Pencil } from "lucide-react";
import { api, type ModelRow, type ModelSourceRow, type QueryParams } from "@/lib/api";
import { formatCost, formatNumber } from "@/lib/format";
import { agentLabel } from "@/lib/format";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Skeleton } from "@/components/ui/skeleton";
import { DistributionPie } from "@/components/charts";
import { LoadError } from "@/components/LoadError";
import { UnpricedBadge } from "@/components/UnpricedBadge";
import { useI18n } from "@/lib/i18n";
import { modelDistribution } from "@/lib/modelDistribution";
import { formatCacheRatio, formatCacheSavings } from "@/lib/cacheMetricFormat";
import { ReportExport } from "@/components/ReportExport";
import { Button } from "@/components/ui/button";
import { useModelDisplayNameRevision } from "@/lib/useModelDisplayNames";
import { modelSourceCountKey } from "@/lib/modelDisplayNames";
import { ModelNameEditor } from "@/components/ModelNameEditor";

const sourceKey = (source: Pick<ModelSourceRow, "agent" | "rawModelId">) =>
  JSON.stringify([source.agent, source.rawModelId]);

export function ModelsPage({
  params,
  refreshKey,
}: {
  params: QueryParams;
  refreshKey: number;
}) {
  const { t } = useI18n();
  const formatTokens = useTokenFormatter();
  const queryKey = JSON.stringify([params.sinceMs, params.untilMs, params.costMode]);
  const [result, setResult] = useState<{ queryKey: string; rows: ModelRow[] } | null>(null);
  const models = result?.queryKey === queryKey ? result.rows : null;
  const [page, setPage] = useState(0);
  const [pageSize, setPageSize] = useState(20);
  const listTitle = useRef<HTMLSpanElement>(null);
  const [error, setError] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [displayRevision, refreshDisplayNames] = useModelDisplayNameRevision();
  const [expandedModel, setExpandedModel] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ model: ModelRow; agent: string } | null>(null);
  const [copyStatus, setCopyStatus] = useState<{ source: string; copied: boolean } | null>(null);

  useEffect(() => {
    let cancelled = false;
    setError(false);
    api
      .getModels(params)
      .then((rows) => !cancelled && setResult({ queryKey, rows }))
      .catch(() => !cancelled && setError(true));
    return () => {
      cancelled = true;
    };
  }, [params.sinceMs, params.untilMs, params.costMode, queryKey, refreshKey, attempt, displayRevision]);

  const totalPages = Math.max(1, Math.ceil((models?.length ?? 0) / pageSize));
  const currentPage = Math.min(page, totalPages - 1);
  const pageStart = currentPage * pageSize;

  useEffect(() => {
    setPage(0);
    setExpandedModel(null);
    setCopyStatus(null);
  }, [queryKey, pageSize]);

  useEffect(() => {
    setPage((previous) => Math.min(previous, totalPages - 1));
  }, [totalPages]);

  function changePage(next: number) {
    setPage(next);
    setExpandedModel(null);
    setCopyStatus(null);
    listTitle.current?.focus({ preventScroll: true });
    listTitle.current?.scrollIntoView({ block: "start" });
  }

  async function copyRawModelId(source: ModelSourceRow) {
    const identity = sourceKey(source);
    try {
      await navigator.clipboard.writeText(source.rawModelId);
      setCopyStatus({ source: identity, copied: true });
    } catch {
      setCopyStatus({ source: identity, copied: false });
    }
  }

  const other = t("chart.other");
  const costPie = useMemo(
    () => modelDistribution(models?.flatMap((model) => model.sources) ?? [], "cost", other),
    [models, other],
  );
  const tokenPie = useMemo(
    () => modelDistribution(models?.flatMap((model) => model.sources) ?? [], "totalTokens", other),
    [models, other],
  );

  if (error) {
    return <LoadError onRetry={() => setAttempt((a) => a + 1)} />;
  }
  if (!models) {
    return <Skeleton className="h-80" />;
  }

  return (
    <div className="space-y-4">
      <div className="flex justify-end">
        <ReportExport request={{ kind: "models", query: params, granularity: "day" }} />
      </div>
      <div className="grid gap-4 lg:grid-cols-2">
        <Card>
          <CardHeader>
            <CardTitle>{t("models.costDist")}</CardTitle>
          </CardHeader>
          <CardContent>
            <DistributionPie data={costPie} valueFormatter={formatCost} />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>{t("models.tokenDist")}</CardTitle>
          </CardHeader>
          <CardContent>
            <DistributionPie data={tokenPie} valueFormatter={formatTokens} />
          </CardContent>
        </Card>
      </div>
      <Card>
        <CardHeader>
          <CardTitle>
            <span ref={listTitle} tabIndex={-1}>
              {t("models.all")} <span className="font-normal">({formatNumber(models.length)})</span>
            </span>
          </CardTitle>
          <p className="text-xs text-muted-foreground">{t("models.cacheExplanation")}</p>
        </CardHeader>
        <CardContent className="p-0">
          <Table className="min-w-max [&_th]:whitespace-nowrap [&_td]:whitespace-nowrap max-lg:[&_th]:px-2 max-lg:[&_td]:px-2">
            <TableHeader>
              <TableRow>
                <TableHead>{t("th.model")}</TableHead>
                <TableHead
                  scope="col"
                  className="whitespace-nowrap bg-primary/15 text-right text-foreground normal-case"
                >
                  {t("th.totalTokens")}
                </TableHead>
                <TableHead className="text-right">{t("th.input")}</TableHead>
                <TableHead className="text-right">{t("th.output")}</TableHead>
                <TableHead className="text-right">{t("th.cacheWrite")}</TableHead>
                <TableHead className="text-right">{t("th.cacheRead")}</TableHead>
                <TableHead className="text-right">{t("models.cacheRatio")}</TableHead>
                <TableHead className="text-right">{t("models.cacheSavings")}</TableHead>
                <TableHead className="text-right">{t("th.requests")}</TableHead>
                <TableHead className="text-right">{t("th.cost")}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {models.length === 0 && (
                <TableRow>
                  <TableCell colSpan={10} className="py-8 text-center text-muted-foreground">
                    {t("common.empty")}
                  </TableCell>
                </TableRow>
              )}
              {models.slice(pageStart, pageStart + pageSize).map((m) => (
                <Fragment key={m.model}>
                  <TableRow>
                    <TableCell className="font-medium">
                      <span className="flex max-w-80 items-center gap-1.5 max-lg:max-w-44">
                        <span className="truncate" title={`${m.displayName ?? m.model}\n${m.model}`}>
                          {m.displayName ?? m.model}
                        </span>
                        <button
                          type="button"
                          disabled={m.sources.length === 0}
                          aria-label={`${t("models.editName")} · ${m.model}`}
                          aria-haspopup="dialog"
                          title={t("models.editName")}
                          className="shrink-0 rounded-md p-1.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50"
                          onClick={() => setEditing({ model: m, agent: m.sources[0].agent })}
                        >
                          <Pencil aria-hidden="true" className="h-3.5 w-3.5" />
                        </button>
                        {m.priced === false && <UnpricedBadge />}
                        <button
                          type="button"
                          className="shrink-0 text-xs font-normal text-muted-foreground hover:text-foreground"
                          aria-expanded={expandedModel === m.model}
                          onClick={() => {
                            setExpandedModel((current) => current === m.model ? null : m.model);
                          }}
                        >
                          {t(modelSourceCountKey(m.sources.length), { n: m.sources.length })}
                        </button>
                      </span>
                    </TableCell>
                    <TableCell className="whitespace-nowrap bg-primary/10 text-right tabular-nums">
                      <span title={formatNumber(m.totalTokens)} className="select-text">
                        {formatTokens(m.totalTokens)}
                      </span>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      <span title={formatNumber(m.inputTokens)}>{formatTokens(m.inputTokens)}</span>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      <span title={formatNumber(m.outputTokens)}>{formatTokens(m.outputTokens)}</span>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      <span title={formatNumber(m.cacheCreationTokens)}>{formatTokens(m.cacheCreationTokens)}</span>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      <span title={formatNumber(m.cacheReadTokens)}>{formatTokens(m.cacheReadTokens)}</span>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      {formatCacheRatio(m.cacheReadRatio, t("common.unknown"))}
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      {formatCacheSavings(m.cacheNetSavings, t("common.unknown"))}
                    </TableCell>
                    <TableCell className="text-right tabular-nums">
                      {formatNumber(m.requests)}
                    </TableCell>
                    <TableCell className="text-right font-medium tabular-nums">
                      {formatCost(m.cost)}
                    </TableCell>
                  </TableRow>
                  {expandedModel === m.model && (
                    <TableRow className="hover:bg-transparent">
                      <TableCell colSpan={10} className="bg-muted/30 p-3">
                        <div className="space-y-3 whitespace-normal">
                          {m.sources.map((source) => {
                            const identity = sourceKey(source);
                            const copied = copyStatus?.source === identity && copyStatus.copied;
                            const copyFailed = copyStatus?.source === identity && !copyStatus.copied;
                            return (
                              <div key={identity} className="grid gap-2 rounded-lg border border-border/70 p-3 md:grid-cols-[minmax(0,1fr)_auto] md:items-center">
                                <div className="min-w-0 space-y-1">
                                  <div className="flex flex-wrap items-center gap-2 text-sm">
                                    <span className="break-all font-medium">{agentLabel(source.agent)}</span>
                                    <span className="min-w-0 break-all text-xs text-muted-foreground">
                                      {t("models.displayName")}: {source.displayName || source.rawModelId}
                                    </span>
                                  </div>
                                  <div className="break-all font-mono text-xs text-muted-foreground">
                                    <span className="mr-1 font-sans">{t("models.rawId")}:</span>
                                    {source.rawModelId}
                                  </div>
                                  <div className="text-xs text-muted-foreground">
                                    {t("models.sourceUsage", {
                                      requests: formatNumber(source.requests),
                                      tokens: formatNumber(source.totalTokens),
                                      cost: formatCost(source.cost),
                                    })}
                                  </div>
                                  {copied && <p role="status" className="text-xs text-emerald-600">{t("models.copiedId")}</p>}
                                  {copyFailed && <p role="status" className="text-xs text-destructive">{t("models.copyFailed")}</p>}
                                </div>
                                <div className="flex flex-wrap gap-2">
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    onClick={() => void copyRawModelId(source)}
                                    aria-label={`${t("models.copyId")} · ${source.rawModelId}`}
                                  >
                                    <Copy className="h-3.5 w-3.5" />
                                    {t("models.copyId")}
                                  </Button>
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    onClick={() => setEditing({ model: m, agent: source.agent })}
                                  >
                                    {t("models.editName")}
                                  </Button>
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      </TableCell>
                    </TableRow>
                  )}
                </Fragment>
              ))}
            </TableBody>
          </Table>
          {models.length > 0 && (
            <nav
              aria-label={t("models.pagination")}
              className="flex flex-wrap items-center justify-between gap-3 border-t border-border px-5 py-3"
            >
              <span role="status" className="text-xs text-muted-foreground">
                {t("models.pageRange", {
                  start: formatNumber(pageStart + 1),
                  end: formatNumber(Math.min(pageStart + pageSize, models.length)),
                  total: formatNumber(models.length),
                })}
              </span>
              <label className="flex items-center gap-2 text-xs text-muted-foreground">
                {t("models.rowsPerPage")}
                <select
                  value={pageSize}
                  onChange={(event) => {
                    setPageSize(Number(event.target.value));
                    changePage(0);
                  }}
                  className="h-8 rounded-md border border-border bg-background px-2 text-foreground focus-visible:outline-2 focus-visible:outline-ring"
                >
                  {[20, 50, 100].map((size) => <option key={size} value={size}>{size}</option>)}
                </select>
              </label>
              <div className="flex items-center gap-3">
                <Button type="button" variant="outline" size="sm" disabled={currentPage === 0}
                  onClick={() => changePage(currentPage - 1)}>
                  {t("models.previousPage")}
                </Button>
                <span className="text-xs text-muted-foreground">
                  {t("models.page", { page: currentPage + 1, total: totalPages })}
                </span>
                <Button type="button" variant="outline" size="sm" disabled={currentPage + 1 >= totalPages}
                  onClick={() => changePage(currentPage + 1)}>
                  {t("models.nextPage")}
                </Button>
              </div>
            </nav>
          )}
        </CardContent>
      </Card>
      {editing && (
        <ModelNameEditor
          model={editing.model}
          initialAgent={editing.agent}
          onClose={() => setEditing(null)}
          onSaved={refreshDisplayNames}
        />
      )}
    </div>
  );
}
