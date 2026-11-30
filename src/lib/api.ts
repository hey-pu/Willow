import { invoke } from "@tauri-apps/api/core";
import type { TokenUnit } from "./tokenFormat";
import {
  listen,
  type EventCallback,
  type UnlistenFn,
} from "@tauri-apps/api/event";

/** True inside the Tauri app; false in a plain browser (dev preview /
 *  design QA), where deterministic mock data is served instead. */
export const IN_TAURI = "__TAURI_INTERNALS__" in window;

const call = <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> =>
  IN_TAURI
    ? invoke<T>(cmd, args)
    : import("./mockApi").then((m) => m.mockInvoke<T>(cmd, args));

/** `listen()` that no-ops in the browser preview. */
export function onEvent<T>(
  event: string,
  handler: EventCallback<T>,
): Promise<UnlistenFn> {
  return IN_TAURI ? listen(event, handler) : Promise.resolve(() => {});
}

export type PrimaryMetric = "tokens" | "cost";
export type CostMode = "auto" | "calculate" | "display";
export interface BackupStatus {
  collectionReady: boolean;
  canRestore: boolean;
  restoredPendingCollection: boolean;
  recoveryPending: boolean;
}

export interface BackupAppearance {
  theme: "light" | "dark";
  accent: "amber" | "blue" | "emerald" | "violet" | "rose";
}

export interface BackupPreferences {
  trayMode: "cost" | "tokens" | "off";
  costMode: CostMode;
  language: "en" | "zh";
  tokenUnit: TokenUnit;
  primaryMetric: PrimaryMetric;
  modelDisplayNames: Record<string, Record<string, string>>;
  appearance: BackupAppearance;
}

export interface BackupPreview {
  backupId: string;
  formatVersion: number;
  appVersion: string;
  databaseVersion: number;
  createdAtMs: number;
  summary: {
    records: number;
    firstTimestampMs: number | null;
    lastTimestampMs: number | null;
    sources: { agent: string; records: number; requests: number }[];
    subscriptions: number;
    priceRules: number;
    budgets: number;
  };
}

export interface BackupSelection {
  path: string;
  preview: BackupPreview;
}
export interface Totals {
  cost: number;
  inputTokens: number;
  outputTokens: number;
  cacheCreationTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  requests: number;
  sessions: number;
  activeDays: number;
}

export interface AgentBreakdown {
  agent: string;
  cost: number;
  totalTokens: number;
  requests: number;
  sessions: number;
}

export interface Overview {
  totals: Totals;
  byAgent: AgentBreakdown[];
}

export interface LiveTokenBucket {
  timestampMs: number;
  totalTokens: number;
}

export interface LiveTokenSample {
  sampledAtMs: number;
  windowMs: number;
  buckets: LiveTokenBucket[];
  generationWindowMs: number;
  generationBuckets: LiveTokenBucket[];
}

export interface DailyRow {
  date: string;
  agent: string;
  cost: number;
  inputTokens: number;
  outputTokens: number;
  cacheCreationTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  requests: number;
}

export interface ModelSourceRow {
  agent: string;
  rawModelId: string;
  displayName: string | null;
  cost: number;
  inputTokens: number;
  outputTokens: number;
  cacheCreationTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  requests: number;
  priced: boolean;
  cacheReadRatio: number | null;
  cacheNetSavings: number | null;
}

export interface ModelRow {
  model: string;
  displayName: string | null;
  sources: ModelSourceRow[];
  cost: number;
  inputTokens: number;
  outputTokens: number;
  cacheCreationTokens: number;
  cacheReadTokens: number;
  totalTokens: number;
  requests: number;
  /** False when no price is known for the model: its cost is $0 and
   *  unreliable, not free. */
  priced: boolean;
  cacheReadRatio: number | null;
  cacheNetSavings: number | null;
}

export type ReportFormat = "csv" | "json";
export interface ReportRequest {
  kind: "trends" | "models" | "sessions" | "projects";
  query: QueryParams & { agent?: string; project?: string; projects?: string[]; search?: string; sessionId?: string };
  granularity: "hour" | "day" | "week" | "month";
}
export interface ReportRow {
  period: string | null;
  model: string | null;
  agent: string | null;
  project: string | null;
  sessionId: string | null;
  firstTs: number;
  lastTs: number;
  inputTokens: number;
  outputTokens: number;
  cacheCreation5m: number;
  cacheCreation1h: number;
  cacheReadTokens: number;
  totalTokens: number;
  requests: number;
  sessions: number;
  costUsd: number;
  priced: boolean;
  models: string[];
  modelMappings: ModelMapping[];
  cacheReadRatio: number | null;
  cacheNetSavings: number | null;
}
export interface ModelMapping {
  agent: string;
  rawModelId: string;
  displayName: string | null;
}
export interface UsageReport {
  schemaVersion: 1;
  generatedAtMs: number;
  request: ReportRequest;
  unpricedModels: string[];
  rows: ReportRow[];
}

export interface SessionRow {
  sessionId: string;
  agent: string;
  project: string;
  firstTs: number;
  lastTs: number;
  cost: number;
  totalTokens: number;
  requests: number;
  models: string;
}

export type SessionCursor = Pick<SessionRow, "lastTs" | "agent" | "sessionId">;

export interface SessionsPageQuery extends QueryParams {
  search?: string;
  agent?: string;
  cursor?: SessionCursor;
  limit?: number;
}

export interface SessionsPageData {
  rows: SessionRow[];
  total: number;
  nextCursor: SessionCursor | null;
  agents: string[];
}

export interface ProjectRow {
  project: string;
  cost: number;
  totalTokens: number;
  requests: number;
  sessions: number;
}

/** A 5-hour billing block. Blocks are computed independently per agent;
 *  gap blocks carry the agent too. */
export interface Block {
  id: string;
  agent: string;
  startMs: number;
  endMs: number;
  actualEndMs: number | null;
  isActive: boolean;
  isGap: boolean;
  cost: number;
  totalTokens: number;
  requests: number;
  models: string[];
  burnRateTpm: number | null;
  burnRateCostPerHour: number | null;
}

export interface ScanStats {
  filesTotal: number;
  filesParsed: number;
  filesRemoved: number;
  entriesInserted: number;
  durationMs: number;
}

export interface SourceInfo {
  agent: string;
  label: string;
  dirs: string[];
  fileCount: number;
  detected: boolean;
  hasUsage: boolean;
  variants: string[];
  customDirs: string[];
  capability: "read" | "discovery-only";
  lastScanMs: number | null;
  lastSuccessMs: number | null;
  recordCount: number;
  reason: string | null;
}

/** Geometry of the MacBook notch, logical px; all zeros when absent. */
export interface NotchInfo {
  hasNotch: boolean;
  notchWidth: number;
  barHeight: number;
  screenWidth: number;
}

export interface PricingStatus {
  /** "snapshot" = the offline price table embedded in the build. */
  source: "snapshot" | "online";
  /** YYYY-MM-DD of the embedded offline price table. */
  snapshotDate: string;
  /** When online prices were last fetched; null if never. */
  fetchedAtMs: number | null;
  modelCount: number;
  lastError: string | null;
  refreshing: boolean;
  /** Models with recorded usage but no known price (counted as $0). */
  unpricedModels: string[];
}

export type PriceRulePricing =
  | { kind: "alias"; targetModel: string }
  | {
      kind: "custom";
      inputPerMillion: number;
      outputPerMillion: number;
      cacheReadPerMillion: number;
      cacheWrite5mPerMillion: number;
      cacheWrite1hPerMillion: number;
    };

export interface PriceRule {
  id: string;
  model: string;
  agent: string | null;
  effectiveFromMs: number;
  pricing: PriceRulePricing;
}

export interface PricePreview {
  affectedRequests: number;
  previousCost: number;
  calculatedCost: number;
}

export interface Budget {
  id: string;
  agent: string | null;
  period: "day" | "month";
  metric: "tokens" | "usd";
  limit: number;
  enabled: boolean;
}

export interface BudgetNotice {
  budgetId: string;
  ruleRevision: number;
  agent: string | null;
  metric: "tokens" | "usd";
  period: "day" | "month";
  periodStart: string;
  threshold: number;
  value: number;
  limit: number;
  createdAtMs: number;
  read: boolean;
  unpricedRecords: number | null;
  notificationError: string | null;
}

export interface BudgetUsage {
  budgetId: string;
  value: number;
  pricedRequests: number;
  unknownRequests: number;
  unpricedRecords: number;
}

export type BudgetState = [{ budgets: Budget[]; notices: BudgetNotice[] }, BudgetUsage[]];

export type UiLang = "en" | "zh";

export interface QueryParams {
  sinceMs?: number;
  untilMs?: number;
  costMode?: CostMode;
  subscriptionRoi?: boolean;
}

export function isCostMode(v: unknown): v is CostMode {
  return v === "auto" || v === "calculate" || v === "display";
}

/** Local midnight `days - 1` calendar days ago (so "7d" covers today + 6
 *  prior days). Calendar arithmetic keeps it on midnight across DST.
 *  Call it at fetch time: the bound moves every midnight. */
export const api = {
  getBackupStatus: () => call<BackupStatus>("get_backup_status"),
  getRestoredBackupPreferences: () => call<BackupPreferences | null>("get_restored_backup_preferences"),
  acknowledgeRestoredBackupPreferences: () => call<void>("acknowledge_restored_backup_preferences"),
  confirmStartCollection: () => call<ScanStats>("confirm_start_collection"),
  createUsageBackup: (appearance: BackupAppearance) =>
    call<string | null>("create_usage_backup", { appearance }),
  previewUsageBackup: () => call<BackupSelection | null>("preview_usage_backup"),
  restoreUsageBackup: (path: string, backupId: string) =>
    call<BackupPreferences>("restore_usage_backup", { path, backupId }),
  getBudgetState: () => call<BudgetState>("get_budget_state"),
  saveBudgets: (budgets: Budget[]) => call<void>("save_budgets", { budgets }),
  markBudgetNoticesRead: () => call<void>("mark_budget_notices_read"),
  getUsageReport: (request: ReportRequest) =>
    call<UsageReport>("get_usage_report", { request }),
  renderUsageReport: (request: ReportRequest, format: ReportFormat) =>
    call<string>("render_usage_report", { request, format }),
  exportUsageReport: (request: ReportRequest, format: ReportFormat) =>
    call<string | null>("export_usage_report", { request, format }),
  getSubscriptionState: () => call<import("./subscriptions").SubscriptionState | null>("get_subscription_state"),
  saveSubscriptionState: (expectedRevision: number | null, plans: import("./subscriptions").Subscription[]) =>
    call<import("./subscriptions").SubscriptionState>("save_subscription_state", { expectedRevision, plans }),
  getAutostart: () => call<boolean>("get_autostart"),
  setAutostart: (enabled: boolean) => call<boolean>("set_autostart", { enabled }),
  getPrimaryMetric: () => call<PrimaryMetric>("get_primary_metric"),
  setPrimaryMetric: (metric: PrimaryMetric) => call<void>("set_primary_metric", { metric }),
  getTokenUnit: () => call<TokenUnit>("get_token_unit"),
  setTokenUnit: (unit: TokenUnit) => call<void>("set_token_unit", { unit }),
  refreshData: () => call<ScanStats>("refresh_data"),
  getLiveTokenRate: () => call<LiveTokenSample>("get_live_token_rate"),
  getOverview: (p: QueryParams) => call<Overview>("get_overview", { ...p }),
  getDaily: (p: QueryParams) => call<DailyRow[]>("get_daily", { ...p }),
  /** Same row shape as getDaily, bucketed by local hour ("HH:00"). */
  getHourly: (p: QueryParams) => call<DailyRow[]>("get_hourly", { ...p }),
  getModels: (p: QueryParams) => call<ModelRow[]>("get_models", { ...p }),
  setModelDisplayName: (agent: string, rawModelId: string, displayName: string) =>
    call<string | null>("set_model_display_name", { agent, rawModelId, displayName }),
  getSessions: (p: QueryParams & { limit?: number }) =>
    call<SessionRow[]>("get_sessions", { ...p }),
  getSessionsPage: (p: SessionsPageQuery) =>
    call<SessionsPageData>("get_sessions_page", { ...p }),
  getProjects: (p: QueryParams & { limit?: number; sortBy?: PrimaryMetric }) =>
    call<ProjectRow[]>("get_projects", { ...p }),
  /** Without `agent`, every agent's blocks, most recent first. */
  getBlocks: (p: { sinceMs?: number; costMode?: CostMode; agent?: string }) =>
    call<Block[]>("get_blocks", { ...p }),
  getActiveBlock: (costMode: CostMode) =>
    call<Block | null>("get_active_block", { costMode }),
  getSources: () => call<SourceInfo[]>("get_sources"),
  chooseSourceDir: () => call<string | null>("choose_source_dir"),
  validateSourceDir: (agent: string, path: string) => call<number>("validate_source_dir", { agent, path }),
  addSourceDir: (agent: string, path: string) => call<void>("add_source_dir", { agent, path }),
  removeSourceDir: (agent: string, path: string) => call<void>("remove_source_dir", { agent, path }),
  getQoderCnRecording: () => call<boolean>("get_qoder_cn_recording"),
  setQoderCnRecording: (enabled: boolean) =>
    call<void>("set_qoder_cn_recording", { enabled }),
  getSessionModels: (agent: string, sessionId: string, p: QueryParams) =>
    call<ModelRow[]>("get_session_models", { agent, sessionId, ...p }),
  getTrayMode: () => call<string>("get_tray_mode"),
  setTrayMode: (mode: string) => call<void>("set_tray_mode", { mode }),
  showMainWindow: () => call<void>("show_main_window"),
  getNotchInfo: () => call<NotchInfo>("get_notch_info"),
  getNotchEnabled: () => call<boolean>("get_notch_enabled"),
  setNotchEnabled: (enabled: boolean) =>
    call<void>("set_notch_enabled", { enabled }),
  notchResize: (width: number, height: number) =>
    call<void>("notch_resize", { width, height }),
  /** The backend owns the cost mode (it also drives the menu-bar title);
   *  changes broadcast `cost-mode-changed` to every window. */
  getCostMode: () => call<CostMode>("get_cost_mode"),
  setCostMode: (mode: CostMode) => call<void>("set_cost_mode", { mode }),
  getPricingStatus: () => call<PricingStatus>("get_pricing_status"),
  getPriceRules: () => call<PriceRule[]>("get_price_rules"),
  previewPriceRules: (rules: PriceRule[]) => call<PricePreview>("preview_price_rules", { rules }),
  savePriceRules: (rules: PriceRule[]) => call<PricePreview>("save_price_rules", { rules }),
  /** Slow (network). Resolves with `lastError` set instead of rejecting
   *  when the fetch fails. */
  refreshPricing: () => call<PricingStatus>("refresh_pricing"),
  /** Localizes the menu-bar tooltip. */
  setLanguage: (lang: UiLang) => call<void>("set_language", { lang }),
};
