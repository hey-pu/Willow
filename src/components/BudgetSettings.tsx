import { useCallback, useEffect, useState } from "react";
import { api, onEvent, type Budget, type BudgetState, type SourceInfo } from "@/lib/api";
import { agentLabel } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

const field = "w-full rounded-md border border-border bg-background px-2 py-1.5 text-sm";

export function BudgetSettings() {
  const { t } = useI18n();
  const [state, setState] = useState<BudgetState | null>(null);
  const [sources, setSources] = useState<SourceInfo[]>([]);
  const [editor, setEditor] = useState<Budget | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    try {
      const [budgets, availableSources] = await Promise.all([api.getBudgetState(), api.getSources()]);
      setState(budgets);
      setSources(availableSources);
    } catch (reason) {
      setError(String(reason));
    }
  }, []);

  useEffect(() => {
    void load();
    const listeners = ["budget-updated", "usage-updated"].map((event) => onEvent(event, () => void load()));
    return () => { listeners.forEach((listener) => void listener.then((unlisten) => unlisten())); };
  }, [load]);

  const save = async (budgets: Budget[]) => {
    setBusy(true);
    setError("");
    try {
      await api.saveBudgets(budgets);
      setEditor(null);
      await load();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };

  const submit = () => {
    if (!editor || !state) return;
    if (!Number.isFinite(editor.limit) || editor.limit <= 0) {
      setError(t("budget.invalid"));
      return;
    }
    const budgets = state[0].budgets.filter((budget) => budget.id !== editor.id);
    void save([...budgets, editor]);
  };

  return (
    <Card>
      <CardHeader><CardTitle>{t("budget.title")}</CardTitle></CardHeader>
      <CardContent className="space-y-4">
        {state?.[0].budgets.length === 0 && <p className="text-sm text-muted-foreground">{t("budget.empty")}</p>}
        {state?.[0].budgets.map((budget) => {
          const usage = state[1].find((item) => item.budgetId === budget.id);
          return (
            <div key={budget.id} className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-border p-3">
              <div className="min-w-0 max-w-full space-y-1 break-all text-sm">
                <div className="font-medium">{budget.agent ? agentLabel(budget.agent) : t("budget.all")} · {t(budget.period === "day" ? "budget.day" : "budget.month")} · {t(budget.metric === "usd" ? "budget.usd" : "budget.tokens")}</div>
                <div>{budget.metric === "usd" && usage && usage.unpricedRecords > 0 && `${t("budget.partial")} · `}{usage?.value.toLocaleString(undefined, { maximumFractionDigits: budget.metric === "usd" ? 4 : 0 }) ?? "—"} / {budget.limit.toLocaleString()} {!budget.enabled && `(${t("budget.enabled")}: off)`}</div>
                {budget.metric === "usd" && usage && <div className="text-xs text-muted-foreground">{t("budget.priced")}: {usage.pricedRequests} · {t("budget.unknown")}: {usage.unknownRequests} · {t("budget.unpricedRecords")}: {usage.unpricedRecords}</div>}
              </div>
              <div className="flex gap-2">
                <Button size="sm" variant="outline" onClick={() => setEditor({ ...budget })}>{t("budget.edit")}</Button>
                <Button size="sm" variant="outline" disabled={busy} onClick={() => void save(state[0].budgets.filter((item) => item.id !== budget.id))}>{t("budget.delete")}</Button>
              </div>
            </div>
          );
        })}
        {editor ? (
          <div className="grid gap-3 rounded-md border border-border p-3 sm:grid-cols-2">
            <label className="space-y-1 text-sm">{t("budget.agent")}
              <select className={field} value={editor.agent ?? ""} onChange={(event) => setEditor({ ...editor, agent: event.target.value || null })}>
                <option value="">{t("budget.all")}</option>
                {sources.map((source) => <option key={source.agent} value={source.agent}>{agentLabel(source.agent)}</option>)}
              </select>
            </label>
            <label className="space-y-1 text-sm">{t("budget.period")}
              <select className={field} value={editor.period} onChange={(event) => setEditor({ ...editor, period: event.target.value as Budget["period"] })}>
                <option value="day">{t("budget.day")}</option><option value="month">{t("budget.month")}</option>
              </select>
            </label>
            <label className="space-y-1 text-sm">{t("budget.metric")}
              <select className={field} value={editor.metric} onChange={(event) => setEditor({ ...editor, metric: event.target.value as Budget["metric"] })}>
                <option value="tokens">{t("budget.tokens")}</option><option value="usd">{t("budget.usd")}</option>
              </select>
            </label>
            <label className="space-y-1 text-sm">{t("budget.limit")}
              <input className={field} type="number" min="0" step="any" value={editor.limit || ""} onChange={(event) => setEditor({ ...editor, limit: Number(event.target.value) })} />
            </label>
            <label className="flex items-center gap-2 text-sm"><input type="checkbox" checked={editor.enabled} onChange={(event) => setEditor({ ...editor, enabled: event.target.checked })} />{t("budget.enabled")}</label>
            <div className="flex gap-2"><Button size="sm" disabled={busy} onClick={submit}>{t("budget.save")}</Button><Button size="sm" variant="outline" onClick={() => setEditor(null)}>{t("budget.cancel")}</Button></div>
          </div>
        ) : <Button size="sm" variant="outline" onClick={() => setEditor({ id: crypto.randomUUID(), agent: null, period: "month", metric: "usd", limit: 0, enabled: false })}>{t("budget.add")}</Button>}
        {error && <p role="alert" className="break-all text-sm text-destructive">{error}</p>}
        {state && state[0].notices.length > 0 && <div className="space-y-2 border-t border-border pt-4">
          <div className="flex items-center justify-between gap-2"><h4 className="text-sm font-medium">{t("budget.history")}</h4><Button size="sm" variant="outline" onClick={() => void api.markBudgetNoticesRead().then(load).catch((reason) => setError(String(reason)))}>{t("budget.read")}</Button></div>
          <p className="text-xs text-muted-foreground">{t("budget.systemNote")}</p>
          {[...state[0].notices].reverse().map((notice) => <div key={`${notice.budgetId}-${notice.ruleRevision}-${notice.period}-${notice.periodStart}-${notice.threshold}`} className="space-y-1 break-all text-sm">
            <div>{!notice.read && "● "}{notice.agent ? agentLabel(notice.agent) : t("budget.all")} · {t(notice.period === "day" ? "budget.day" : "budget.month")} · {t(notice.metric === "usd" ? "budget.usd" : "budget.tokens")} · {notice.periodStart} · {notice.threshold}% · {notice.metric === "usd" && notice.unpricedRecords !== 0 && `${t(notice.unpricedRecords == null ? "budget.coverageUnknown" : "budget.partial")} · `}{notice.value.toLocaleString()} / {notice.limit.toLocaleString()}</div>
            {notice.notificationError && <p className="text-xs text-destructive">{t("budget.notificationFailed")} · {notice.notificationError}</p>}
          </div>)}
        </div>}
      </CardContent>
    </Card>
  );
}
