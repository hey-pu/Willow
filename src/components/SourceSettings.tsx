import { Button } from "@/components/ui/button";
import { agentLabel } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { SourceInfo } from "@/lib/api";

export function SourceSettings({
  sources,
  selected,
  onSelect,
  onAdd,
  error,
  busy,
}: {
  sources: SourceInfo[];
  selected: string;
  onSelect: (agent: string) => void;
  onAdd: () => void;
  error: string;
  busy: boolean;
}) {
  const { t } = useI18n();
  return (
    <>
      <div className="flex flex-wrap items-center gap-2">
        <select
          aria-label={t("settings.sourceAgent")}
          value={selected}
          disabled={busy}
          onChange={(event) => onSelect(event.target.value)}
          className="min-w-0 max-w-full rounded-md border border-border bg-background px-2 py-1.5 text-sm"
        >
          <option value="">{t("settings.sourceAgent")}</option>
          {sources.filter((source) => source.capability === "read").map((source) => (
            <option key={source.agent} value={source.agent}>{agentLabel(source.agent)}</option>
          ))}
        </select>
        <Button size="sm" variant="outline" disabled={!selected || busy} onClick={onAdd}>
          {t("settings.addSource")}
        </Button>
      </div>
      {error && <p role="alert" className="break-all text-xs text-destructive">{error}</p>}
    </>
  );
}
