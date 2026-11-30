import { LiveTokenRate } from "@/components/LiveTokenRate";
import { usePrimaryMetric } from "@/lib/primaryMetric";
import { useTokenFormatter } from "@/lib/tokenUnits";
import { useCallback, useEffect, useRef, useState } from "react";
import { emit } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  Check,
  Flame,
  LayoutDashboard,
  RefreshCw,
} from "lucide-react";
import { IN_TAURI, api } from "@/lib/api";
import {
  agentLabel,
  formatCost,
  formatNumber,
  formatTime,
} from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { useTodayStats } from "@/lib/useTodayStats";
import { cn } from "@/lib/utils";
import { Logo } from "@/components/Logo";

export function QuickPanel() {
  const { t } = useI18n();
  const formatTokens = useTokenFormatter();
  const { metric } = usePrimaryMetric();
  const tokenFirst = metric === "tokens";
  // Reloads when shown, on live usage updates and on a slow poll so the
  // burn rate stays current. The panel is hidden ~99% of the time
  // (hide-on-blur, webview stays alive), so polls and watcher events are
  // skipped while hidden — the reload on show catches up.
  const { stats, error, reload } = useTodayStats({
    month: true,
    pollMs: 30_000,
    pauseWhileHidden: true,
  });
  const [refreshing, setRefreshing] = useState(false);
  const [justRefreshed, setJustRefreshed] = useState(false);
  const [refreshFailed, setRefreshFailed] = useState(false);
  const feedbackTimer = useRef<number | undefined>(undefined);

  useEffect(() => () => window.clearTimeout(feedbackTimer.current), []);

  // Minimum spin + a brief check mark: the file watcher keeps data
  // current, so the scan usually finishes in milliseconds and the click
  // would otherwise look like a no-op.
  const refresh = useCallback(async () => {
    setRefreshing(true);
    setRefreshFailed(false);
    window.clearTimeout(feedbackTimer.current);
    try {
      await Promise.all([
        api.refreshData(),
        new Promise((r) => setTimeout(r, 500)),
      ]);
      await reload();
      setJustRefreshed(true);
      feedbackTimer.current = window.setTimeout(
        () => setJustRefreshed(false),
        1800,
      );
    } catch (e) {
      console.error("refresh failed:", e);
      setRefreshFailed(true);
      feedbackTimer.current = window.setTimeout(
        () => setRefreshFailed(false),
        4000,
      );
    } finally {
      setRefreshing(false);
    }
  }, [reload]);

  // Deep link: open the main window already switched to the right page.
  const openPage = useCallback(async (page: string) => {
    try {
      await api.showMainWindow();
      if (IN_TAURI) {
        await emit("navigate-page", page);
      }
    } catch (e) {
      console.error("opening the dashboard failed:", e);
    }
  }, []);

  const block = stats?.activeBlock ?? null;

  return (
    <div className="quick-panel-surface flex h-screen flex-col overflow-hidden rounded-2xl border border-border bg-background p-4 text-foreground">
      {/* Header */}
      <div className="mb-3 flex shrink-0 items-center justify-between">
        <div className="flex items-center gap-2">
          <Logo size={24} />
          <span className="text-sm font-semibold">Willow</span>
        </div>
        <button
          onClick={refresh}
          disabled={refreshing}
          className="rounded-md p-1.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={refreshFailed ? t("app.refreshFailed") : t("app.refresh")}
          aria-label={refreshFailed ? t("app.refreshFailed") : t("app.refresh")}
        >
          {refreshFailed && !refreshing ? (
            <AlertTriangle className="h-3.5 w-3.5 text-red-500" />
          ) : justRefreshed && !refreshing ? (
            <Check className="h-3.5 w-3.5 text-primary" />
          ) : (
            <RefreshCw className={cn("h-3.5 w-3.5", refreshing && "animate-spin")} />
          )}
        </button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto">
      {/* Load failure: keep the last good numbers, say they may be stale. */}
      {error && (
        <div
          role="alert"
          className="mb-3 flex items-center justify-between gap-2 rounded-lg bg-red-500/10 px-3 py-1.5 text-xs text-red-500"
        >
          <span className="flex items-center gap-1.5">
            <AlertTriangle className="h-3.5 w-3.5" />
            {t("common.loadFailed")}
          </span>
          <button
            type="button"
            onClick={() => void reload()}
            className="rounded px-1.5 py-0.5 font-medium transition-colors hover:bg-red-500/10"
          >
            {t("common.retry")}
          </button>
        </div>
      )}

      {/* Today cost — every card deep-links into the matching page */}
      <button
        type="button"
        onClick={() => openPage("overview")}
        className="w-full rounded-xl bg-card p-4 text-left transition-colors hover:bg-accent/60"
      >
        <div className="text-xs text-muted-foreground">{t(tokenFirst ? "quick.todayTokens" : "quick.todayCost")}</div>
        <div title={stats && tokenFirst ? formatNumber(stats.todayTokens) : undefined} className={cn("mt-1 text-3xl font-bold tabular-nums", tokenFirst ? "text-primary" : "text-cost")}>
          {stats ? tokenFirst ? formatTokens(stats.todayTokens) : formatCost(stats.todayCost) : "—"}
        </div>
        <div className="mt-1 text-xs tabular-nums text-muted-foreground">
          {t(tokenFirst ? "quick.todayCost" : "quick.todayTokens")}: {stats ? tokenFirst ? formatCost(stats.todayCost) : `${formatTokens(stats.todayTokens)} ${t("unit.tok")}` : "—"}
        </div>
      </button>

      <LiveTokenRate compact />

      {/* Stats grid */}
      <div className="mt-3 grid grid-cols-3 gap-2">
        <MiniStat
          label={t(tokenFirst ? "quick.todayCost" : "quick.todayTokens")}
          value={stats ? tokenFirst ? formatCost(stats.todayCost) : formatTokens(stats.todayTokens) : "—"}
          exactValue={stats && !tokenFirst ? formatNumber(stats.todayTokens) : undefined}
          onClick={() => openPage("models")}
        />
        <MiniStat
          label={t("quick.todayRequests")}
          value={stats ? formatNumber(stats.todayRequests) : "—"}
          onClick={() => openPage("sessions")}
        />
        <MiniStat
          label={t(tokenFirst ? "quick.monthTokens" : "quick.monthCost")}
          value={tokenFirst ? stats?.monthTokens != null ? formatTokens(stats.monthTokens) : "—" : stats?.monthCost != null ? formatCost(stats.monthCost) : "—"}
          exactValue={tokenFirst && stats?.monthTokens != null ? formatNumber(stats.monthTokens) : undefined}
          onClick={() => openPage("trends")}
        />
      </div>

      {/* Active block (of the most recently active agent; blocks are per
          agent, so the header names whose it is). */}
      <button
        type="button"
        onClick={() => openPage("blocks")}
        className="mt-3 w-full rounded-xl bg-card p-4 text-left transition-colors hover:bg-accent/60"
      >
        <div className="flex items-center gap-1.5 text-xs text-muted-foreground">
          <Flame
            className={cn("h-3.5 w-3.5 shrink-0", block ? "text-primary" : "")}
          />
          <span className="truncate">
            {t("quick.activeBlock")}
            {block && ` · ${agentLabel(block.agent)}`}
          </span>
        </div>
        {block ? (
          <div className="mt-2 space-y-2">
            <div className="flex items-baseline justify-between">
              <span className="text-xl font-semibold tabular-nums">
                {tokenFirst ? `${formatTokens(block.totalTokens)} ${t("unit.tok")}` : formatCost(block.cost)}
              </span>
              <span className="text-xs text-muted-foreground">
                {tokenFirst ? formatCost(block.cost) : `${formatTokens(block.totalTokens)} ${t("unit.tok")}`}
              </span>
            </div>
            <div className="space-y-1 text-xs text-muted-foreground">
              {block.burnRateTpm != null && (
                <div className="flex justify-between">
                  <span>{t("quick.burnRate")}</span>
                  <span className="tabular-nums text-foreground">
                    {formatTokens(Math.round(block.burnRateTpm))}
                    {t("unit.perMin")}
                  </span>
                </div>
              )}
              {block.burnRateCostPerHour != null && (
                <div className="flex justify-between">
                  <span>{t("quick.costRate")}</span>
                  <span className="tabular-nums text-foreground">
                    {formatCost(block.burnRateCostPerHour)}
                    {t("unit.perHour")}
                  </span>
                </div>
              )}
              <div className="flex justify-between">
                <span>{t("quick.blockEnds")}</span>
                <span className="tabular-nums text-foreground">
                  {formatTime(block.endMs)}
                </span>
              </div>
            </div>
          </div>
        ) : (
          <div className="mt-3 text-sm text-muted-foreground">
            {t("quick.noActiveBlock")}
          </div>
        )}
      </button>

      </div>

      {/* Footer */}
      <button
        onClick={() =>
          api
            .showMainWindow()
            .catch((e) => console.error("opening the dashboard failed:", e))
        }
        className="mt-3 flex w-full shrink-0 items-center justify-center gap-2 rounded-lg bg-primary py-2 text-sm font-medium text-primary-foreground transition-opacity hover:opacity-90"
      >
        <LayoutDashboard className="h-4 w-4" />
        {t("quick.openDashboard")}
      </button>
    </div>
  );
}

function MiniStat({
  label,
  value,
  exactValue,
  onClick,
}: {
  label: string;
  value: string;
  exactValue?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="min-w-0 rounded-xl bg-card p-3 text-left transition-colors hover:bg-accent/60"
    >
      <div className="truncate text-[10px] text-muted-foreground">{label}</div>
      <div title={exactValue} className="mt-0.5 truncate text-sm font-semibold tabular-nums">
        {value}
      </div>
    </button>
  );
}
