import { useEffect, useState } from "react";
import { Archive, FolderOpen, RefreshCw } from "lucide-react";
import { api, IN_TAURI, onEvent, type BackupSelection, type BackupStatus, type SourceInfo } from "@/lib/api";
import { agentLabel, formatDateTime, formatNumber } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { useTheme } from "@/lib/theme";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

export function BackupSettings({
  firstRun = false,
  onCollectionStarted,
}: {
  firstRun?: boolean;
  onCollectionStarted?: () => void;
}) {
  const { t, setLang } = useI18n();
  const { mode, accent, setMode, setAccent } = useTheme();
  const [status, setStatus] = useState<BackupStatus | null>(null);
  const [selection, setSelection] = useState<BackupSelection | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [savedPath, setSavedPath] = useState("");
  const [sources, setSources] = useState<SourceInfo[]>([]);
  const [sourceAgent, setSourceAgent] = useState("");
  const [addedPaths, setAddedPaths] = useState<string[]>([]);

  useEffect(() => {
    let disposed = false;
    const refresh = () => api.getBackupStatus()
      .then((next) => { if (!disposed) setStatus(next); })
      .catch((failure) => { if (!disposed) setError(String(failure)); });
    void refresh();
    const unlisten = onEvent("collection-status-changed", refresh);
    const usageUnlisten = onEvent("usage-updated", refresh);
    void api.getRestoredBackupPreferences().then(async (preferences) => {
      if (disposed || !preferences) return;
      setLang(preferences.language);
      setMode(preferences.appearance.theme);
      setAccent(preferences.appearance.accent);
      await api.acknowledgeRestoredBackupPreferences();
    }).catch((failure) => { if (!disposed) setError(String(failure)); });
    if (firstRun) {
      void api.getSources()
        .then((next) => { if (!disposed) setSources(next.filter((source) => source.capability === "read")); })
        .catch((failure) => { if (!disposed) setError(String(failure)); });
    }
    return () => {
      disposed = true;
      void unlisten.then((stop) => stop());
      void usageUnlisten.then((stop) => stop());
    };
  }, [firstRun, setAccent, setLang, setMode]);

  async function saveBackup() {
    setBusy(true);
    setError("");
    setSavedPath("");
    try {
      const path = await api.createUsageBackup({ theme: mode, accent });
      if (path) setSavedPath(path);
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  async function chooseBackup() {
    setBusy(true);
    setError("");
    setSelection(null);
    try {
      setSelection(await api.previewUsageBackup());
      setStatus(await api.getBackupStatus());
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  async function restoreBackup() {
    if (!selection) return;
    setBusy(true);
    setError("");
    try {
      const restored = await api.restoreUsageBackup(selection.path, selection.preview.backupId);
      setLang(restored.language);
      setMode(restored.appearance.theme);
      setAccent(restored.appearance.accent);
      window.location.reload();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  async function startCollection() {
    setBusy(true);
    setError("");
    try {
      await api.confirmStartCollection();
      setStatus(await api.getBackupStatus());
      onCollectionStarted?.();
    } catch (failure) {
      setError(String(failure));
      setStatus(await api.getBackupStatus());
    } finally {
      setBusy(false);
    }
  }

  async function chooseSource() {
    setBusy(true);
    setError("");
    try {
      const path = await api.chooseSourceDir();
      if (!path) return;
      await api.validateSourceDir(sourceAgent, path);
      await api.addSourceDir(sourceAgent, path);
      setAddedPaths((paths) => [...paths, `${agentLabel(sourceAgent)} · ${path}`]);
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  const summary = selection?.preview.summary;
  const span = summary?.firstTimestampMs != null && summary.lastTimestampMs != null
    ? `${formatDateTime(summary.firstTimestampMs)} – ${formatDateTime(summary.lastTimestampMs)}`
    : t("backup.noUsage");

  return (
    <Card>
      <CardHeader className="flex-row items-center gap-2 space-y-0">
        <Archive className="h-4 w-4 text-muted-foreground" />
        <CardTitle>{t(firstRun ? "backup.welcome" : "backup.title")}</CardTitle>
      </CardHeader>
      <CardContent className="space-y-4">
        <p className="max-w-2xl text-sm text-muted-foreground">
          {t(firstRun
            ? status?.restoredPendingCollection ? "backup.restored" : "backup.firstRun"
            : "backup.description")}
        </p>
        {!IN_TAURI && <p className="text-sm text-muted-foreground">{t("backup.desktopOnly")}</p>}
        <div className="flex flex-wrap gap-2">
          {!firstRun && (
            <Button size="sm" variant="outline" disabled={!IN_TAURI || busy} onClick={saveBackup}>
              {t("backup.save")}
            </Button>
          )}
          <Button size="sm" variant="outline" disabled={!IN_TAURI || busy} onClick={chooseBackup}>
            <FolderOpen className="h-3.5 w-3.5" />
            {t("backup.choose")}
          </Button>
          {firstRun && (
            <Button size="sm" disabled={!status || status.recoveryPending || busy} onClick={startCollection}>
              {busy && <RefreshCw className="h-3.5 w-3.5 animate-spin" />}
              {t("backup.startCollection")}
            </Button>
          )}
        </div>
        {firstRun && status?.restoredPendingCollection && (
          <div className="space-y-2">
            <p className="text-sm text-muted-foreground">{t("backup.chooseLocalSources")}</p>
            <div className="flex flex-wrap gap-2">
              <select
                aria-label={t("settings.sourceAgent")}
                value={sourceAgent}
                disabled={busy}
                onChange={(event) => setSourceAgent(event.target.value)}
                className="rounded-md border border-border bg-background px-2 py-1.5 text-sm"
              >
                <option value="">{t("settings.sourceAgent")}</option>
                {sources.map((source) => <option key={source.agent} value={source.agent}>{agentLabel(source.agent)}</option>)}
              </select>
              <Button size="sm" variant="outline" disabled={!sourceAgent || busy} onClick={chooseSource}>
                {t("settings.addSource")}
              </Button>
            </div>
            {addedPaths.map((path) => <p key={path} className="break-all text-xs text-muted-foreground">{path}</p>)}
          </div>
        )}
        {savedPath && (
          <p role="status" className="break-all text-sm">
            {t("backup.saved", { path: savedPath })}
          </p>
        )}
        {selection && summary && (
          <div className="space-y-3 rounded-lg border border-border p-3">
            <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-5 gap-y-2 break-all text-sm">
              <dt className="text-muted-foreground">{t("backup.created")}</dt>
              <dd>{formatDateTime(selection.preview.createdAtMs)}</dd>
              <dt className="text-muted-foreground">{t("backup.version")}</dt>
              <dd>{t("backup.versionValue", {
                app: selection.preview.appVersion,
                format: selection.preview.formatVersion,
                database: selection.preview.databaseVersion,
              })}</dd>
              <dt className="text-muted-foreground">{t("backup.range")}</dt>
              <dd>{span}</dd>
              <dt className="text-muted-foreground">{t("backup.records")}</dt>
              <dd>{formatNumber(summary.records)}</dd>
              <dt className="text-muted-foreground">{t("backup.includes")}</dt>
              <dd>{t("backup.counts", {
                subscriptions: summary.subscriptions,
                rules: summary.priceRules,
                budgets: summary.budgets,
              })}</dd>
            </dl>
            {summary.sources.length > 0 && (
              <ul className="space-y-1 text-sm">
                {summary.sources.map((source) => (
                  <li key={source.agent} className="flex justify-between gap-3">
                    <span className="min-w-0 break-all">{agentLabel(source.agent)}</span>
                    <span className="shrink-0 text-muted-foreground">{t("backup.sourceCount", {
                      records: formatNumber(source.records),
                      requests: formatNumber(source.requests),
                    })}</span>
                  </li>
                ))}
              </ul>
            )}
            <p className="text-xs text-muted-foreground">{t("backup.localSettings")}</p>
            <p className="text-xs text-muted-foreground">{t("backup.legacyIdentity")}</p>
            {status && !status.canRestore && (
              <p role="status" className="text-sm text-muted-foreground">{t(status.recoveryPending ? "backup.pending" : "backup.nonEmpty")}</p>
            )}
            <Button size="sm" disabled={(!status?.canRestore && !status?.recoveryPending) || busy} onClick={restoreBackup}>
              {t("backup.restore")}
            </Button>
          </div>
        )}
        {error && <p role="alert" className="break-all text-sm text-destructive">{error}</p>}
      </CardContent>
    </Card>
  );
}

export function CollectionSetup({ onReady }: { onReady: () => void }) {
  return (
    <main className="mx-auto flex min-h-screen w-full max-w-2xl items-center p-6">
      <div className="w-full">
        <BackupSettings firstRun onCollectionStarted={onReady} />
      </div>
    </main>
  );
}
