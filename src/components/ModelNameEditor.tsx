import { useEffect, useId, useRef, useState } from "react";
import { api, type ModelRow } from "@/lib/api";
import { agentLabel } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { Button } from "@/components/ui/button";

export function ModelNameEditor({
  model,
  initialAgent,
  onClose,
  onSaved,
}: {
  model: ModelRow;
  initialAgent: string;
  onClose: () => void;
  onSaved: () => void;
}) {
  const { t } = useI18n();
  const id = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const [agent, setAgent] = useState(initialAgent);
  const source = model.sources.find((entry) => entry.agent === agent)!;
  const [draftName, setDraftName] = useState(source.displayName ?? source.rawModelId);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => element.close();
  }, []);

  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, [agent]);

  async function save() {
    if (busy) return;
    const normalized = draftName.trim();
    if (normalized.length > 80) {
      setError(t("models.nameLengthError"));
      return;
    }
    if (/[\u0000-\u001f\u007f\u2028\u2029]/.test(normalized)) {
      setError(t("models.nameLineError"));
      return;
    }
    setBusy(true);
    setError("");
    try {
      await api.setModelDisplayName(source.agent, source.rawModelId, draftName);
      onSaved();
      onClose();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <dialog
      ref={dialog}
      aria-labelledby={`${id}-title`}
      aria-describedby={`${id}-hint`}
      onCancel={(event) => {
        event.preventDefault();
        if (!busy) onClose();
      }}
      className="fixed inset-0 m-auto max-h-[calc(100dvh-3rem)] w-[calc(100%-3rem)] max-w-lg overflow-y-auto rounded-xl border border-border bg-card p-6 text-foreground shadow-lg backdrop:bg-black/45"
    >
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <h2 id={`${id}-title`} className="text-lg font-semibold">{t("models.editName")}</h2>
        <label className="block space-y-1.5 text-sm">
          <span>{t("models.source")}</span>
          <select
            value={agent}
            disabled={busy}
            onChange={(event) => {
              const next = model.sources.find((entry) => entry.agent === event.target.value)!;
              setAgent(next.agent);
              setDraftName(next.displayName ?? next.rawModelId);
              setError("");
            }}
            className="h-9 w-full rounded-md border border-border bg-background px-2 focus-visible:outline-2 focus-visible:outline-ring"
          >
            {model.sources.map((entry) => (
              <option key={entry.agent} value={entry.agent}>{agentLabel(entry.agent)}</option>
            ))}
          </select>
        </label>
        <div className="space-y-1 text-xs text-muted-foreground">
          <p>{t("models.rawId")}</p>
          <p className="break-all font-mono select-text">{source.rawModelId}</p>
        </div>
        <label className="block space-y-1.5 text-sm">
          <span>{t("models.displayName")}</span>
          <input
            ref={input}
            value={draftName}
            disabled={busy}
            onChange={(event) => {
              setDraftName(event.target.value);
              setError("");
            }}
            aria-invalid={!!error}
            aria-describedby={error ? `${id}-error ${id}-hint` : `${id}-hint`}
            className="h-9 w-full rounded-md border border-border bg-background px-3 select-text focus-visible:outline-2 focus-visible:outline-ring"
          />
        </label>
        <p id={`${id}-hint`} className="text-xs text-muted-foreground">{t("models.nameHint")}</p>
        {error && <p id={`${id}-error`} role="alert" className="break-all text-sm text-destructive">{error}</p>}
        <div className="flex flex-wrap items-center justify-end gap-2">
          <Button
            type="button"
            variant="ghost"
            disabled={busy}
            className="mr-auto"
            onClick={() => {
              setDraftName("");
              setError("");
              input.current?.focus();
            }}
          >
            {t("models.resetName")}
          </Button>
          <Button type="button" variant="outline" disabled={busy} onClick={onClose}>
            {t("models.cancelEdit")}
          </Button>
          <Button type="submit" disabled={busy} aria-busy={busy}>{t("models.saveName")}</Button>
        </div>
      </form>
    </dialog>
  );
}
