import { useEffect, useMemo, useState } from "react";
import { TrendingUp } from "lucide-react";
import { api, IN_TAURI, type AgentBreakdown } from "@/lib/api";
import { agentLabel, formatCost } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { useSubscriptions } from "@/lib/subscriptions";
import { calculateSubscriptionValues, subscriptionRowsForMonth } from "@/lib/subscriptionPeriods";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";

export function RoiCard(_props: {
  monthByAgent: AgentBreakdown[] | null;
  failed?: boolean;
  onRetry?: () => void;
}) {
  const { lang, t } = useI18n();
  const { subscriptions, ready, error, retry } = useSubscriptions();
  const [offset, setOffset] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [result, setResult] = useState<{ key: string; values: number[] } | null>(null);
  const [failed, setFailed] = useState(false);
  const selected = useMemo(() => {
    const date = new Date();
    date.setDate(1);
    date.setMonth(date.getMonth() + offset);
    return offset === 0 ? Date.now() : new Date(date.getFullYear(), date.getMonth() + 1, 0, 12).getTime();
  }, [offset]);
  const rows = useMemo(() => subscriptionRowsForMonth(subscriptions, selected, Date.now()), [subscriptions, selected]);
  const key = JSON.stringify([subscriptions, selected, attempt]);

  useEffect(() => {
    if (!ready || rows.length === 0) return;
    let cancelled = false;
    setFailed(false);
    async function calculate() {
      const values = await calculateSubscriptionValues(subscriptions, rows, api.getOverview);
      if (!cancelled) setResult({ key, values });
    }
    calculate().catch((error) => {
      console.error("Subscription ROI failed:", error);
      if (!cancelled) setFailed(true);
    });
    return () => { cancelled = true; };
  }, [key, ready, rows, subscriptions, _props.monthByAgent]);

  if (ready && subscriptions.length === 0) return null;
  const current = result?.key === key ? result.values : null;
  const commonPeriod = rows.length > 0 && rows.every((row) => row.start === rows[0].start && row.end === rows[0].end);
  const dateText = (value: number) => new Date(value).toLocaleDateString(lang === "zh" ? "zh-CN" : "en-US");
  return (
    <Card>
      <CardHeader className="flex-row items-center justify-between space-y-0">
        <CardTitle className="flex items-center gap-2"><TrendingUp className="h-4 w-4 text-primary" />{t("roi.title")}</CardTitle>
        <div className="flex items-center gap-2">
          <Button variant="outline" size="sm" onClick={() => setOffset((value) => value - 1)} aria-label={lang === "zh" ? "上个月" : "Previous month"}>←</Button>
          <span className="text-xs">{new Date(selected).toLocaleDateString(lang === "zh" ? "zh-CN" : "en-US", { year: "numeric", month: "short" })}</span>
          <Button variant="outline" size="sm" disabled={offset === 0} onClick={() => setOffset((value) => value + 1)} aria-label={lang === "zh" ? "下个月" : "Next month"}>→</Button>
        </div>
      </CardHeader>
      <CardContent className="space-y-3">
        {(failed || error) ? <div className="flex gap-2 text-sm">{t("common.loadFailed")}<Button variant="outline" size="sm" onClick={() => { retry(); setAttempt((value) => value + 1); }}>{t("common.retry")}</Button></div>
          : !ready || (rows.length > 0 && !current) ? <Skeleton className="h-12" />
          : rows.length === 0 ? <p className="text-sm text-muted-foreground">{lang === "zh" ? "该月份没有订阅账期" : "No subscription periods in this month"}</p>
          : <>
            {rows.map((row, index) => <div key={`${row.plan.id}-${row.start}`} className="flex flex-wrap justify-between gap-2 text-sm">
              <div className="min-w-0 flex-1 basis-48"><div className="break-all font-medium">{row.terms.name || t("roi.untitled")}</div>
                <div className="break-all text-xs text-muted-foreground">{dateText(row.start)} – {dateText(row.end)} · {row.terms.agents.map(agentLabel).join(", ")}</div></div>
              <div className="shrink-0 whitespace-nowrap tabular-nums">{formatCost(current![index])} / {formatCost(row.terms.monthlyUsd)}</div>
            </div>)}
            {commonPeriod && rows.length > 1 && <div className="border-t pt-2 text-sm font-medium">{lang === "zh" ? "合计" : "Total"} {formatCost(current!.reduce((sum, value) => sum + value, 0))} / {formatCost(rows.reduce((sum, row) => sum + row.terms.monthlyUsd, 0))}</div>}
          </>}
        <p className="text-xs text-muted-foreground">{lang === "zh" ? "API 等值按账期内有效价格计算，重叠套餐按月费分摊。结束日期为不含当日的边界。" : "API value uses prices effective during each period. Overlapping plans share usage in proportion to their fees. End dates are exclusive."}</p>
        {!IN_TAURI && <p className="text-xs text-muted-foreground">{lang === "zh" ? "演示数据使用示例价格，金额仅供对账演示。" : "Demo data uses illustrative prices for reconciliation."}</p>}
      </CardContent>
    </Card>
  );
}
