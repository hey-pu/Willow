import { usePrimaryMetric } from "@/lib/primaryMetric";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  CreditCard,
  Database,
  DollarSign,
  FolderSearch,
  Languages,
  MenuSquare,
  Palette,
  RefreshCw,
  Rocket,
  Trash2,
} from "lucide-react";
import {
  IN_TAURI,
  api,
  onEvent,
  type CostMode,
  type NotchInfo,
  type PricingStatus,
  type ScanStats,
  type SourceInfo,
} from "@/lib/api";
import { agentLabel, formatDateTime, formatNumber } from "@/lib/format";
import { useI18n, type I18nKey, type Lang } from "@/lib/i18n";
import { useSubscriptions } from "@/lib/subscriptions";
import { AgentMultiSelect } from "@/components/AgentMultiSelect";
import { SourceSettings } from "@/components/SourceSettings";
import { PricingRules } from "@/components/PricingRules";
import { BackupSettings } from "@/components/BackupSettings";
import { BudgetSettings } from "@/components/BudgetSettings";
import { BrandIcon, agentBrand, subscriptionBrand } from "@/components/BrandIcon";
import { UpdateSettings } from "@/components/UpdateNotice";
import { ACCENTS, useTheme, type AccentKey, type ThemeMode } from "@/lib/theme";
import { cn } from "@/lib/utils";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useTokenUnits } from "@/lib/tokenUnits";
import type { TokenUnit } from "@/lib/tokenFormat";

/** What the menu bar shows when the notch bar is not in use (the backend
 *  hides the menu-bar title by itself while the notch bar is shown). */
type TrayMode = "cost" | "tokens" | "off";

const isTrayMode = (v: unknown): v is TrayMode =>
  v === "cost" || v === "tokens" || v === "off";

const IS_WINDOWS = navigator.userAgent.includes("Windows");

const SUB_PRESETS: { name: string; monthlyUsd: number; agents: string[] }[] = [
  { name: "Claude Pro", monthlyUsd: 20, agents: ["claude-code"] },
  { name: "Claude Max 5×", monthlyUsd: 100, agents: ["claude-code"] },
  { name: "Claude Max 20×", monthlyUsd: 200, agents: ["claude-code"] },
  { name: "ChatGPT Plus", monthlyUsd: 20, agents: ["codex"] },
  { name: "ChatGPT Pro", monthlyUsd: 200, agents: ["codex"] },
  { name: "Copilot Pro", monthlyUsd: 10, agents: ["copilot"] },
  { name: "Gemini Advanced", monthlyUsd: 20, agents: ["gemini"] },
];

export function SettingsPage({
  costMode,
  onCostModeChange,
  lastScan,
}: {
  costMode: CostMode;
  /** Optimistic; rejects (after rolling back) if the backend refuses. */
  onCostModeChange: (mode: CostMode) => Promise<void>;
  lastScan: ScanStats | null;
}) {
  const { t, lang, setLang } = useI18n();
  const { mode, accent, setMode, setAccent } = useTheme();
  const { unit: tokenUnit, ready: unitReady, setUnit } = useTokenUnits();
  const [unitSaving, setUnitSaving] = useState(false);
  const { metric: primaryMetric, ready: metricReady, setMetric } = usePrimaryMetric();
  const [metricSaving, setMetricSaving] = useState(false);
  const { subscriptions, ready: subscriptionsReady, error: subscriptionsError, retry: retrySubscriptions, add, update, remove } = useSubscriptions();
  const [subscriptionDrafts, setSubscriptionDrafts] = useState<Record<string, { name: string; monthlyUsd: number; agents: string[]; renewalDay: number }>>({});
  const [sources, setSources] = useState<SourceInfo[]>([]);
  const [sourceAgent, setSourceAgent] = useState("");
  const [sourceError, setSourceError] = useState("");
  const [sourceBusy, setSourceBusy] = useState(false);
  const [qoderCnRecording, setQoderCnRecording] = useState(false);
  const [qoderChanged, setQoderChanged] = useState(false);
  const [trayMode, setTrayMode] = useState<TrayMode>("cost");
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [autostartSaving, setAutostartSaving] = useState(false);
  const [autostartReadError, setAutostartReadError] = useState(false);
  const autostartRequest = useRef<{ saving: boolean } | null>(null);
  const [showInactive, setShowInactive] = useState(false);
  // Notch companion bar: the position picker only appears on notched
  // MacBooks. The backend enforces exclusivity (no menu-bar title while
  // the notch bar is shown), so switching position is a single call.
  const [notchSupported, setNotchSupported] = useState(false);
  const [notchEnabled, setNotchEnabled] = useState(false);
  const notchOn = notchSupported && notchEnabled;
  // A setting the backend refused: the control has already been rolled
  // back; this banner says why it jumped back.
  const [saveError, setSaveError] = useState(false);
  const saveErrorTimer = useRef<number | undefined>(undefined);
  const [pricing, setPricing] = useState<PricingStatus | null>(null);
  const [pricingLoadError, setPricingLoadError] = useState(false);
  const [pricingBusy, setPricingBusy] = useState(false);
  // Two-step delete: first click arms the button (turns into a red
  // "confirm" label), second click deletes; auto-disarms after 3s.
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  const askRemove = (id: string) => {
    if (confirmRemove === id) {
      remove(id);
      setConfirmRemove(null);
      return;
    }
    setConfirmRemove(id);
    setTimeout(() => setConfirmRemove((c) => (c === id ? null : c)), 3000);
  };

  const failSave = useCallback((what: string, e: unknown) => {
    console.error(`${what} failed:`, e);
    setSaveError(true);
    window.clearTimeout(saveErrorTimer.current);
    saveErrorTimer.current = window.setTimeout(() => setSaveError(false), 5000);
  }, []);

  useEffect(() => () => window.clearTimeout(saveErrorTimer.current), []);

  useEffect(() => {
    let cancelled = false;
    const readSources = () => api
      .getSources()
      .then((s) => { if (!cancelled) setSources(s); })
      .catch((e) => console.error("get_sources failed:", e));
    readSources();
    const unlistenSources = onEvent("sources-updated", readSources);
    api.getQoderCnRecording()
      .then((enabled) => !cancelled && setQoderCnRecording(enabled))
      .catch((e) => console.error("get_qoder_cn_recording failed:", e));
    Promise.all([api.getNotchInfo(), api.getNotchEnabled(), api.getTrayMode()])
      .then(([info, enabled, tray]) => {
        if (cancelled) return;
        setNotchSupported(info.hasNotch);
        setNotchEnabled(enabled);
        if (isTrayMode(tray)) setTrayMode(tray);
      })
      .catch((e) => console.error("reading display settings failed:", e));
    // Displays come and go (clamshell, external monitor): follow them.
    const unlistenNotch = onEvent<NotchInfo>("notch-info-changed", (e) =>
      setNotchSupported(e.payload.hasNotch),
    );
    return () => {
      cancelled = true;
      unlistenSources.then((fn) => fn());
      unlistenNotch.then((fn) => fn());
    };
  }, []);

  useEffect(() => {
    if (!IN_TAURI) return;
    const read = () => {
      if (autostartRequest.current?.saving) return;
      const request = { saving: false };
      autostartRequest.current = request;
      api.getAutostart()
        .then((enabled) => {
          if (autostartRequest.current !== request) return;
          setAutostart(enabled);
          setAutostartReadError(false);
        })
        .catch((error) => {
          if (autostartRequest.current !== request) return;
          console.error("autostart query failed:", error);
          setAutostart(null);
          setAutostartReadError(true);
        });
    };
    read();
    window.addEventListener("focus", read);
    return () => {
      autostartRequest.current = null;
      window.removeEventListener("focus", read);
    };
  }, []);

  // Pricing status: read once, then follow the backend's broadcasts
  // (manual or daily auto refresh) and new usage (unpriced models list).
  useEffect(() => {
    let cancelled = false;
    const read = () =>
      api
        .getPricingStatus()
        .then((s) => {
          if (cancelled) return;
          setPricing(s);
          setPricingLoadError(false);
        })
        .catch((e) => {
          console.error("get_pricing_status failed:", e);
          if (!cancelled) setPricingLoadError(true);
        });
    read();
    const unlistenPricing = onEvent<PricingStatus>("pricing-updated", (e) => {
      setPricing(e.payload);
      setPricingLoadError(false);
    });
    const unlistenUsage = onEvent("usage-updated", () => read());
    return () => {
      cancelled = true;
      unlistenPricing.then((fn) => fn());
      unlistenUsage.then((fn) => fn());
    };
  }, []);

  const refreshPrices = async () => {
    setPricingBusy(true);
    try {
      // Resolves with `lastError` set when the fetch fails.
      setPricing(await api.refreshPricing());
      setPricingLoadError(false);
    } catch (e) {
      console.error("refresh_pricing failed:", e);
      setPricing((p) =>
        p ? { ...p, refreshing: false, lastError: String(e) } : p,
      );
      if (!pricing) setPricingLoadError(true);
    } finally {
      setPricingBusy(false);
    }
  };
  const pricingRefreshing = pricingBusy || (pricing?.refreshing ?? false);

  /** Optimistic write: show `next` now, restore `prev` if it fails. */
  const persist = async <T,>(
    set: (v: T) => void,
    prev: T,
    next: T,
    write: () => Promise<void>,
    what: string,
  ) => {
    set(next);
    try {
      await write();
    } catch (e) {
      set(prev);
      failSave(what, e);
    }
  };

  const choosePosition = (notch: boolean) => {
    if (notch === notchEnabled) return;
    void persist(
      setNotchEnabled,
      notchEnabled,
      notch,
      () => api.setNotchEnabled(notch),
      "set_notch_enabled",
    );
  };

  const changeTrayMode = (m: TrayMode) => {
    if (m === trayMode) return;
    void persist(
      setTrayMode,
      trayMode,
      m,
      () => api.setTrayMode(m),
      "set_tray_mode",
    );
  };

  const changeCostMode = (m: CostMode) => {
    if (m === costMode) return;
    onCostModeChange(m).catch((e) => failSave("set_cost_mode", e));
  };

  const toggleAutostart = async () => {
    if (!IN_TAURI || autostart === null || autostartRequest.current?.saving) return;
    const request = { saving: true };
    autostartRequest.current = request;
    setAutostartSaving(true);
    try {
      const enabled = await api.setAutostart(!autostart);
      if (autostartRequest.current === request) setAutostart(enabled);
    } catch (error) {
      if (autostartRequest.current === request) failSave("autostart toggle", error);
    } finally {
      if (autostartRequest.current === request) {
        autostartRequest.current = null;
        setAutostartSaving(false);
      }
    }
  };

  const languages: { value: Lang; label: string }[] = [
    { value: "zh", label: "中文" },
    { value: "en", label: "English" },
  ];

  const modes: { value: CostMode; label: string; desc: string }[] = [
    {
      value: "auto",
      label: t("settings.mode.auto"),
      desc: t("settings.mode.autoDesc"),
    },
    {
      value: "calculate",
      label: t("settings.mode.calculate"),
      desc: t("settings.mode.calculateDesc"),
    },
    {
      value: "display",
      label: t("settings.mode.display"),
      desc: t("settings.mode.displayDesc"),
    },
  ];

  const pillBtn = (selected: boolean) =>
    cn(
      "rounded-lg border px-4 py-2 text-sm font-medium transition-colors",
      selected
        ? "border-primary bg-primary/10 text-foreground"
        : "border-border text-muted-foreground hover:bg-accent hover:text-foreground",
    );

  const active = sources.filter((s) => s.detected || s.hasUsage || s.fileCount > 0);
  const inactive = sources.filter((s) => !s.detected && !s.hasUsage && s.fileCount === 0);

  return (
    <div className="mx-auto w-full max-w-3xl space-y-4">
      {saveError && (
        <div
          role="alert"
          className="sticky top-0 z-10 flex items-center gap-2 rounded-lg border border-red-500/30 bg-card px-3 py-2 text-xs text-red-500 shadow-sm"
        >
          <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
          {t("settings.saveFailed")}
        </div>
      )}

      {/* Language + General: two compact cards side by side */}
      <div className="grid gap-4 sm:grid-cols-2">
        <Card>
          <CardHeader className="flex-row items-center gap-2 space-y-0">
            <Languages className="h-4 w-4 text-muted-foreground" />
            <CardTitle>{t("settings.language")}</CardTitle>
          </CardHeader>
          <CardContent className="space-y-3">
            <p className="text-xs text-muted-foreground">
              {t("settings.languageDesc")}
            </p>
            <div className="flex gap-2">
              {languages.map((l) => (
                <button
                  key={l.value}
                  onClick={() => setLang(l.value)}
                  aria-pressed={lang === l.value}
                  className={pillBtn(lang === l.value)}
                >
                  {l.label}
                </button>
              ))}
            </div>
          </CardContent>
        </Card>

        <Card>
          <CardHeader className="flex-row items-center gap-2 space-y-0">
            <Rocket className="h-4 w-4 text-muted-foreground" />
            <CardTitle>{t("settings.general")}</CardTitle>
          </CardHeader>
          <CardContent>
            <div className="flex items-center justify-between gap-3 rounded-lg border border-border p-3">
              <div>
                <div id="autostart-label" className="text-sm font-medium">
                  {t("settings.autostart")}
                </div>
                <div
                  id="autostart-desc"
                  className="mt-0.5 text-xs text-muted-foreground"
                >
                  {t("settings.autostartDesc")}
                </div>
                {autostartReadError && (
                  <div role="status" className="mt-1 flex items-center gap-1 text-xs text-muted-foreground">
                    <AlertTriangle className="h-3.5 w-3.5" />
                    {t("common.loadFailed")}
                  </div>
                )}
              </div>
              <button
                type="button"
                onClick={toggleAutostart}
                disabled={!IN_TAURI || autostart === null || autostartSaving}
                className={cn(
                  "relative h-6 w-11 shrink-0 rounded-full transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background disabled:opacity-60",
                  autostart ? "bg-primary" : "bg-muted",
                )}
                role="switch"
                aria-checked={autostart ?? false}
                aria-labelledby="autostart-label"
                aria-describedby="autostart-desc"
              >
                <span
                  className={cn(
                    "absolute top-0.5 h-5 w-5 rounded-full bg-white shadow transition-all",
                    autostart ? "left-[22px]" : "left-0.5",
                  )}
                />
              </button>
            </div>
          </CardContent>
        </Card>
      </div>

      {IN_TAURI && IS_WINDOWS && <UpdateSettings />}

      <BackupSettings />

      <Card>
        <CardHeader className="flex-row items-center gap-2 space-y-0">
          <CreditCard className="h-4 w-4 text-muted-foreground" />
          <CardTitle>{t("settings.subscriptions")}</CardTitle>
        </CardHeader>
        <CardContent className="space-y-3">
          <p className="text-xs text-muted-foreground">
            {t("settings.subscriptionsDesc")}
          </p>

          {subscriptionsError && <div className="flex items-center gap-2 text-sm text-destructive">{t("common.loadFailed")} <Button variant="outline" size="sm" onClick={retrySubscriptions}>{t("common.retry")}</Button></div>}
          {!subscriptionsReady && !subscriptionsError && <Skeleton className="h-16" />}
          {subscriptions.filter((s) => !s.endedAt || s.endedAt > Date.now()).map((s) => {
            const brand = subscriptionBrand(s);
            const initial = (s.name.trim()[0] || "·").toUpperCase();
            const draft = subscriptionDrafts[s.id] ?? s;
            const edit = (patch: Partial<typeof draft>) => setSubscriptionDrafts((previous) => ({
              ...previous, [s.id]: { ...draft, ...patch },
            }));
            return (
              <div
                key={s.id}
                className="group rounded-xl border border-border p-3 transition-colors hover:border-primary/30"
              >
                <div className="flex items-center gap-3">
                  <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-muted text-xs font-semibold text-foreground">
                    {brand ? (
                      <BrandIcon brand={brand} className="h-[18px] w-[18px]" />
                    ) : (
                      initial
                    )}
                  </div>
                  <input
                    value={draft.name}
                    onChange={(e) => edit({ name: e.target.value })}
                    placeholder={t("settings.sub.namePlaceholder")}
                    list="sub-presets"
                    className="min-w-0 flex-1 rounded-md bg-transparent px-2 py-1 text-sm font-medium outline-none transition-colors placeholder:font-normal placeholder:text-muted-foreground hover:bg-accent/50 focus:bg-accent/50"
                  />
                  <div className="flex shrink-0 items-center gap-0.5 text-sm tabular-nums">
                    <span className="text-muted-foreground">$</span>
                    <input
                      type="number"
                      min={0}
                      value={draft.monthlyUsd}
                      onChange={(e) =>
                        edit({
                          // Clamp: `min` only guards the spinner arrows,
                          // typed negatives would corrupt the ROI math.
                          monthlyUsd: Math.max(0, Number(e.target.value) || 0),
                        })
                      }
                      className="w-12 bg-transparent text-right outline-none [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none"
                    />
                    <span className="text-xs text-muted-foreground">
                      {t("settings.sub.perMonth")}
                    </span>
                  </div>
                  <button
                    onClick={() => askRemove(s.id)}
                    title={t("settings.sub.remove")}
                    className={cn(
                      "flex shrink-0 items-center gap-1 rounded-md p-1.5 transition-colors",
                      confirmRemove === s.id
                        ? "bg-red-500/10 text-red-500"
                        : "text-muted-foreground hover:bg-red-500/10 hover:text-red-500",
                    )}
                  >
                    <Trash2 className="h-4 w-4" />
                    {confirmRemove === s.id && (
                      <span className="text-xs font-medium">
                        {t("settings.sub.confirmRemove")}
                      </span>
                    )}
                  </button>
                </div>
                <div className="mt-2 flex flex-wrap items-center gap-1.5 pl-11">
                  <span className="shrink-0 text-xs text-muted-foreground">
                    {t("settings.sub.agent")}
                  </span>
                  <AgentMultiSelect
                    value={draft.agents}
                    onChange={(agents) => edit({ agents })}
                  />
                  <label className="flex items-center gap-1 text-xs text-muted-foreground">
                    {lang === "zh" ? "续费日" : "Renewal day"}
                    <input type="number" min={1} max={31} value={draft.renewalDay}
                      onChange={(event) => edit({ renewalDay: Math.min(31, Math.max(1, Number(event.target.value) || 1)) })}
                      className="w-12 rounded border bg-transparent px-1 py-1" />
                  </label>
                  <Button variant="outline" size="sm" disabled={!subscriptionDrafts[s.id]} onClick={async () => {
                    const saved = await update(s.id, { name: draft.name, monthlyUsd: draft.monthlyUsd, agents: draft.agents, renewalDay: draft.renewalDay });
                    if (saved) setSubscriptionDrafts((previous) => { const next = { ...previous }; delete next[s.id]; return next; });
                  }}>{lang === "zh" ? "保存下个账期" : "Save for next period"}</Button>
                </div>
              </div>
            );
          })}

          {subscriptionsReady && subscriptions.length === 0 && (
            <p className="text-xs text-muted-foreground">
              {t("settings.sub.empty")}
            </p>
          )}

          <div className="space-y-2 pt-1">
            <div className="text-xs font-medium text-muted-foreground">
              {t("settings.sub.quickAdd")}
            </div>
            <div className="flex flex-wrap gap-2">
              {SUB_PRESETS.map((p) => (
                <button
                  key={p.name}
                  onClick={() =>
                    add({
                      name: p.name,
                      monthlyUsd: p.monthlyUsd,
                      agents: p.agents,
                    })
                  }
                  className="rounded-full border border-border px-3 py-1 text-xs text-muted-foreground transition-colors hover:border-primary hover:text-foreground"
                >
                  + {p.name}
                </button>
              ))}
              <button
                onClick={() => add({ name: "", monthlyUsd: 0, agents: [] })}
                className="rounded-full border border-dashed border-border px-3 py-1 text-xs text-muted-foreground transition-colors hover:text-foreground"
              >
                {t("settings.sub.custom")}
              </button>
            </div>
          </div>

          <datalist id="sub-presets">
            {SUB_PRESETS.map((p) => (
              <option key={p.name} value={p.name} />
            ))}
          </datalist>
        </CardContent>
      </Card>

      <Card>
        <CardHeader className="flex-row items-center gap-2 space-y-0">
          <Palette className="h-4 w-4 text-muted-foreground" />
          <CardTitle>{t("settings.appearance")}</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-wrap gap-x-10 gap-y-4">
          <div>
            <div className="mb-2 text-xs text-muted-foreground">{t("settings.primaryMetric")}</div>
            <div role="group" aria-label={t("settings.primaryMetric")} className="flex gap-2">
              {(["tokens", "cost"] as const).map((metric) => (
                <button
                  key={metric}
                  type="button"
                  disabled={!metricReady || metricSaving}
                  aria-pressed={primaryMetric === metric}
                  className={cn(pillBtn(primaryMetric === metric), "disabled:opacity-50")}
                  onClick={async () => {
                    if (primaryMetric === metric) return;
                    setMetricSaving(true);
                    try { await setMetric(metric); }
                    catch (error) { failSave("set_primary_metric", error); }
                    finally { setMetricSaving(false); }
                  }}
                >{t(metric === "tokens" ? "settings.primaryTokens" : "settings.primaryCost")}</button>
              ))}
            </div>
            <p className="mt-2 max-w-64 text-xs text-muted-foreground">{t("settings.primaryMetricHint")}</p>
          </div>
          <div>
            <div className="mb-2 text-xs text-muted-foreground">{t("settings.tokenUnit")}</div>
            <div role="group" aria-label={t("settings.tokenUnit")} className="flex gap-2">
              {(["chinese", "international"] as TokenUnit[]).map((unit) => (
                <button
                  key={unit}
                  type="button"
                  disabled={!unitReady || unitSaving}
                  aria-pressed={tokenUnit === unit}
                  className={cn(pillBtn(tokenUnit === unit), "disabled:opacity-50")}
                  onClick={async () => {
                    if (tokenUnit === unit) return;
                    setUnitSaving(true);
                    try { await setUnit(unit); }
                    catch (error) { failSave("set_token_unit", error); }
                    finally { setUnitSaving(false); }
                  }}
                >{t(unit === "chinese" ? "settings.tokenUnitChinese" : "settings.tokenUnitInternational")}</button>
              ))}
            </div>
            <p className="mt-2 text-xs text-muted-foreground">
              {tokenUnit === "chinese" ? "250万 · 2500万 · 1.5亿" : "2.5M · 25M · 150M"}
            </p>
          </div>
          <div>
            <div className="mb-2 text-xs text-muted-foreground">
              {t("settings.themeMode")}
            </div>
            <div className="flex gap-2">
              {(["dark", "light"] as ThemeMode[]).map((m) => (
                <button
                  key={m}
                  onClick={() => setMode(m)}
                  aria-pressed={mode === m}
                  className={pillBtn(mode === m)}
                >
                  {t(m === "dark" ? "settings.theme.dark" : "settings.theme.light")}
                </button>
              ))}
            </div>
          </div>
          <div>
            <div className="mb-2 text-xs text-muted-foreground">
              {t("settings.accentColor")}
            </div>
            <div className="flex h-full items-center gap-3">
              {(Object.keys(ACCENTS) as AccentKey[]).map((key) => (
                <button
                  key={key}
                  onClick={() => setAccent(key)}
                  title={t(`settings.accent.${key}` as const)}
                  aria-label={t(`settings.accent.${key}` as const)}
                  aria-pressed={accent === key}
                  className={cn(
                    "h-8 w-8 rounded-full transition-transform hover:scale-110",
                    accent === key &&
                      "ring-2 ring-foreground ring-offset-2 ring-offset-background",
                  )}
                  style={{ backgroundColor: ACCENTS[key].swatch }}
                />
              ))}
            </div>
          </div>
        </CardContent>
      </Card>

      {/* Usage display and cost mode */}
      <div className="grid gap-4 md:grid-cols-2">
        <Card>
          <CardHeader className="flex-row items-center gap-2 space-y-0">
            <MenuSquare className="h-4 w-4 text-muted-foreground" />
            <CardTitle>{t(IS_WINDOWS ? "settings.trayWindows" : "settings.trayDisplay")}</CardTitle>
          </CardHeader>
          <CardContent className="space-y-3">
            <p className="text-xs text-muted-foreground">
              {t(IS_WINDOWS ? "settings.trayWindowsDesc" : "settings.trayDisplayDesc")}
            </p>
            {!IS_WINDOWS && notchSupported && (
              <div>
                <div className="mb-2 text-xs text-muted-foreground">
                  {t("settings.displayPosition")}
                </div>
                <div className="flex gap-2">
                  <button
                    onClick={() => choosePosition(true)}
                    aria-pressed={notchOn}
                    className={pillBtn(notchOn)}
                  >
                    {t("settings.position.notch")}
                  </button>
                  <button
                    onClick={() => choosePosition(false)}
                    aria-pressed={!notchOn}
                    className={pillBtn(!notchOn)}
                  >
                    {t("settings.position.menubar")}
                  </button>
                </div>
                {notchOn && (
                  <p className="mt-2 text-xs text-muted-foreground">
                    {t("settings.position.notchHint")}
                  </p>
                )}
              </div>
            )}
            {!IS_WINDOWS && !notchOn && (
              <div>
                {notchSupported && (
                  <div className="mb-2 text-xs text-muted-foreground">
                    {t("settings.trayContent")}
                  </div>
                )}
                <div className="flex gap-2">
                  {(
                    [
                      ["cost", "settings.tray.cost"],
                      ["tokens", "settings.tray.tokens"],
                      ["off", "settings.tray.off"],
                    ] as [TrayMode, I18nKey][]
                  ).map(([m, key]) => (
                    <button
                      key={m}
                      onClick={() => changeTrayMode(m)}
                      aria-pressed={trayMode === m}
                      className={pillBtn(trayMode === m)}
                    >
                      {t(key)}
                    </button>
                  ))}
                </div>
              </div>
            )}
          </CardContent>
        </Card>

        <Card>
          <CardHeader className="flex-row items-center gap-2 space-y-0">
            <DollarSign className="h-4 w-4 text-muted-foreground" />
            <CardTitle>{t("settings.costMode")}</CardTitle>
          </CardHeader>
          <CardContent className="flex gap-2">
            {modes.map((m) => (
              <button
                key={m.value}
                onClick={() => changeCostMode(m.value)}
                title={m.desc}
                aria-pressed={costMode === m.value}
                className={cn(
                  "flex-1 rounded-lg border px-2 py-2 text-center text-sm font-medium transition-colors",
                  costMode === m.value
                    ? "border-primary bg-primary/10 text-foreground"
                    : "border-border text-muted-foreground hover:bg-accent hover:text-foreground",
                )}
              >
                {m.label}
              </button>
            ))}
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader className="flex-row items-center gap-2 space-y-0">
          <FolderSearch className="h-4 w-4 text-muted-foreground" />
          <CardTitle>{t("settings.dataSources")}</CardTitle>
        </CardHeader>
        <CardContent className="space-y-3">
          <SourceSettings
            sources={sources}
            selected={sourceAgent}
            onSelect={setSourceAgent}
            error={sourceError}
            busy={sourceBusy}
            onAdd={async () => {
              try {
                setSourceBusy(true);
                setSourceError("");
                const path = await api.chooseSourceDir();
                if (!path) return;
                await api.validateSourceDir(sourceAgent, path);
                await api.addSourceDir(sourceAgent, path);
                await api.refreshData();
                setSources(await api.getSources());
              } catch (error) { setSourceError(String(error)); }
              finally { setSourceBusy(false); }
            }}
          />
          <div className="flex flex-wrap items-start justify-between gap-3 rounded-lg border border-border p-3">
            <div className="max-w-xl">
              <div className="text-sm font-medium">{t("settings.qoderCnRecording")}</div>
              <p className="mt-1 text-xs text-muted-foreground">{t("settings.qoderCnRecordingDesc")}</p>
              {qoderChanged && <p role="status" className="mt-1 text-xs text-amber-600">{t("settings.restartQoder")}</p>}
            </div>
            <Button
              size="sm"
              variant={qoderCnRecording ? "default" : "outline"}
              disabled={!IN_TAURI}
              onClick={async () => {
                const next = !qoderCnRecording;
                try {
                  await api.setQoderCnRecording(next);
                  setQoderCnRecording(next);
                  setQoderChanged(true);
                } catch (e) { failSave("Qoder CN recording", e); }
              }}
            >{qoderCnRecording ? t("settings.turnOff") : t("settings.turnOn")}</Button>
          </div>
          {active.length > 0 && (
            <div className="grid gap-2 sm:grid-cols-2">
              {active.map((s) => {
                const brand = agentBrand(s.agent);
                return (
                  <div
                    key={s.agent}
                    className="rounded-lg border border-border p-3"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        {brand && (
                          <BrandIcon
                            brand={brand}
                            className="h-4 w-4 shrink-0 text-foreground"
                          />
                        )}
                        <span className="truncate text-sm font-medium" title={agentLabel(s.agent)}>
                          {agentLabel(s.agent)}
                        </span>
                      </div>
                      <Badge variant={s.hasUsage ? "success" : "outline"}>
                        {s.hasUsage
                          ? t("settings.files", { n: s.fileCount })
                          : t("settings.sourceDetected")}
                      </Badge>
                    </div>
                    {s.dirs.map((d) => (
                      <div
                        key={d}
                        className="mt-1 break-all font-mono text-[11px] leading-relaxed text-muted-foreground"
                      >
                        {d}
                        {s.customDirs.includes(d) && <button disabled={sourceBusy} className="ml-2 underline disabled:opacity-50" onClick={async () => {
                          try {
                            setSourceBusy(true);
                            setSourceError("");
                            await api.removeSourceDir(s.agent, d);
                            await api.refreshData();
                            setSources(await api.getSources());
                          } catch (error) { setSourceError(String(error)); }
                          finally { setSourceBusy(false); }
                        }}>{t("settings.removeSource")}</button>}
                      </div>
                    ))}
                    {s.capability === "discovery-only" && <p className="mt-1 text-xs text-muted-foreground">{t("settings.discoveryOnly")}</p>}
                    {s.capability === "read" && (
                      <div className="mt-2 space-y-1 text-xs text-muted-foreground">
                        <p>{t("settings.sourceScan")} · {s.lastScanMs ? formatDateTime(s.lastScanMs) : t("settings.sourceNever")}</p>
                        <p>{t("settings.sourceSuccess")} · {s.lastSuccessMs ? formatDateTime(s.lastSuccessMs) : t("settings.sourceNever")}</p>
                        <p>{t("settings.files", { n: s.fileCount })} · {t("settings.sourceRecords", { n: s.recordCount })}</p>
                        <p className="break-all">{s.reason || (s.fileCount === 0 ? t("settings.sourceEmpty") : s.recordCount === 0 ? t("settings.sourceNoUsage") : "")}</p>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          {inactive.length > 0 && (
            <div>
              <button
                onClick={() => setShowInactive((v) => !v)}
                className="flex items-center gap-1 text-xs text-muted-foreground transition-colors hover:text-foreground"
              >
                <ChevronDown
                  className={cn(
                    "h-3.5 w-3.5 transition-transform",
                    showInactive && "rotate-180",
                  )}
                />
                {t("settings.sources.inactive", { n: inactive.length })}
              </button>
              {showInactive && (
                <div className="mt-2 grid grid-cols-2 gap-2 sm:grid-cols-3">
                  {inactive.map((s) => {
                    const brand = agentBrand(s.agent);
                    return (
                      <div
                        key={s.agent}
                        className="flex items-center gap-1.5 rounded-md border border-border/60 px-2 py-1.5 text-xs text-muted-foreground"
                      >
                        {brand && (
                          <BrandIcon
                            brand={brand}
                            className="h-3.5 w-3.5 shrink-0 opacity-60"
                          />
                        )}
                        <span className="truncate">{agentLabel(s.agent)}</span>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {lastScan && (
            <p className="text-xs text-muted-foreground">
              {t("settings.lastScan", {
                parsed: lastScan.filesParsed,
                total: lastScan.filesTotal,
                entries: lastScan.entriesInserted,
                ms: lastScan.durationMs,
              })}
            </p>
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader className="flex-row items-center justify-between gap-2 space-y-0">
          <div className="flex items-center gap-2">
            <Database className="h-4 w-4 text-muted-foreground" />
            <CardTitle>{t("settings.pricing")}</CardTitle>
          </div>
          <Button
            variant="outline"
            size="sm"
            onClick={refreshPrices}
            disabled={pricingRefreshing}
            aria-busy={pricingRefreshing}
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", pricingRefreshing && "animate-spin")}
            />
            {pricingRefreshing ? t("pricing.refreshing") : t("pricing.refresh")}
          </Button>
        </CardHeader>
        <CardContent className="space-y-3">
          <p className="text-xs text-muted-foreground">
            {t("settings.pricingDesc")}
          </p>
          {pricing ? (
            <>
              <div className="grid gap-2 sm:grid-cols-2">
                <div className="rounded-lg border border-border p-3">
                  <div className="text-xs text-muted-foreground">
                    {t("pricing.source")}
                  </div>
                  <div className="mt-0.5 flex items-center gap-2 text-sm font-medium">
                    {pricing.source === "online"
                      ? t("pricing.online")
                      : t("pricing.snapshot")}
                    {pricing.source === "online" && (
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                    )}
                  </div>
                  <div className="mt-0.5 text-xs text-muted-foreground">
                    {pricing.source === "online" && pricing.fetchedAtMs != null
                      ? t("pricing.fetchedAt", {
                          time: formatDateTime(pricing.fetchedAtMs),
                        })
                      : t("pricing.snapshotDate", {
                          date: pricing.snapshotDate,
                        })}
                  </div>
                </div>
                <div className="rounded-lg border border-border p-3">
                  <div className="text-xs text-muted-foreground">
                    {t("pricing.models")}
                  </div>
                  <div className="mt-0.5 text-sm font-medium tabular-nums">
                    {formatNumber(pricing.modelCount)}
                  </div>
                </div>
              </div>

              {pricing.lastError && (
                <p
                  role="alert"
                  className="flex items-start gap-1.5 text-xs text-red-500"
                >
                  <AlertTriangle className="mt-px h-3.5 w-3.5 shrink-0" />
                  <span className="break-words">
                    {t("pricing.lastError", { error: pricing.lastError })}
                  </span>
                </p>
              )}

              {pricing.unpricedModels.length > 0 ? (
                <div className="space-y-2 rounded-lg border border-amber-500/30 bg-amber-500/5 p-3">
                  <div className="text-xs font-medium">
                    {t("pricing.unpricedTitle", {
                      n: pricing.unpricedModels.length,
                    })}
                  </div>
                  <p className="text-xs text-muted-foreground">
                    {t("pricing.unpricedDesc")}
                  </p>
                  <div className="flex flex-wrap gap-1.5">
                    {pricing.unpricedModels.map((m) => (
                      <Badge key={m} variant="outline" className="font-mono">
                        {m}
                      </Badge>
                    ))}
                  </div>
                </div>
              ) : (
                <p className="text-xs text-muted-foreground">
                  {t("pricing.allPriced")}
                </p>
              )}
            </>
          ) : pricingLoadError ? (
            <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <AlertTriangle className="h-3.5 w-3.5" />
              {t("common.loadFailed")}
            </p>
          ) : (
            <Skeleton className="h-16" />
          )}
        </CardContent>
      </Card>
      <PricingRules unpricedModels={pricing?.unpricedModels ?? []} />
      <BudgetSettings />
    </div>
  );
}
