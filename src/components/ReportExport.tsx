import { useState } from "react";
import { api, IN_TAURI, type ReportFormat, type ReportRequest } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { Button } from "@/components/ui/button";

export function ReportExport({ request }: { request: ReportRequest }) {
  const { t } = useI18n();
  const [busy, setBusy] = useState(false);
  const [status, setStatus] = useState<"error" | "cancelled" | "saved" | null>(null);

  const exportReport = async (format: ReportFormat) => {
    setBusy(true);
    setStatus(null);
    try {
      if (IN_TAURI) {
        const path = await api.exportUsageReport(request, format);
        setStatus(path === null ? "cancelled" : "saved");
      } else {
        const content = await api.renderUsageReport(request, format);
        const url = URL.createObjectURL(new Blob([content], {
          type: format === "csv" ? "text/csv;charset=utf-8" : "application/json",
        }));
        const link = document.createElement("a");
        link.href = url;
        link.download = `willow-${request.kind}.${format}`;
        link.click();
        window.setTimeout(() => URL.revokeObjectURL(url), 1000);
        setStatus("saved");
      }
    } catch (error) {
      console.error("report export failed:", error);
      setStatus("error");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-wrap items-center gap-2" aria-busy={busy}>
      <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => exportReport("csv")}>
        {t("report.csv")}
      </Button>
      <Button type="button" variant="outline" size="sm" disabled={busy} onClick={() => exportReport("json")}>
        {t("report.json")}
      </Button>
      <span role="status" className="text-xs text-muted-foreground">
        {busy ? t("report.saving") : status ? t(`report.${status}`) : null}
      </span>
      {!IN_TAURI && <span className="text-xs text-muted-foreground">{t("report.demo")}</span>}
    </div>
  );
}
