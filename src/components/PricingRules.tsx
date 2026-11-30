import { useCallback, useEffect, useRef, useState } from "react";
import { DollarSign } from "lucide-react";
import { api, IN_TAURI, onEvent, type PricePreview, type PriceRule } from "@/lib/api";
import { useI18n, type I18nKey } from "@/lib/i18n";
import { localPriceDate, priceRuleFromEditor, type PriceRuleEditor, type RateKey } from "@/lib/pricingRules";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

const rateFields: { key: RateKey; label: I18nKey }[] = [
  { key: "inputPerMillion", label: "priceRules.input" },
  { key: "outputPerMillion", label: "priceRules.output" },
  { key: "cacheReadPerMillion", label: "priceRules.read" },
  { key: "cacheWrite5mPerMillion", label: "priceRules.write5" },
  { key: "cacheWrite1hPerMillion", label: "priceRules.write1h" },
];
const inputClass = "w-full rounded-md border border-border bg-background px-2 py-1.5 text-sm";

function editorFor(rule?: PriceRule, model = ""): PriceRuleEditor {
  const pricing = rule?.pricing;
  return {
    id: rule?.id ?? crypto.randomUUID(),
    model: rule?.model ?? model,
    agent: rule?.agent ?? "",
    date: localPriceDate(rule?.effectiveFromMs ?? Date.now()),
    kind: pricing?.kind ?? "alias",
    targetModel: pricing?.kind === "alias" ? pricing.targetModel : "",
    rates: Object.fromEntries(rateFields.map(({ key }) => [key, pricing?.kind === "custom" ? String(pricing[key]) : ""])) as Record<RateKey, string>,
  };
}

export function PricingRules({ unpricedModels }: { unpricedModels: string[] }) {
  const { t } = useI18n();
  const [saved, setSaved] = useState<PriceRule[] | null>(null);
  const [rules, setRules] = useState<PriceRule[]>([]);
  const [editor, setEditor] = useState<PriceRuleEditor | null>(null);
  const [preview, setPreview] = useState<PricePreview | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [stale, setStale] = useState(false);
  const revision = useRef(0);

  const invalidate = useCallback(() => {
    revision.current += 1;
    setPreview(null);
  }, []);

  const load = useCallback(async () => {
    setBusy(true);
    setError("");
    try {
      const result = await api.getPriceRules();
      setSaved(result);
      setRules(result);
      setEditor(null);
      setStale(false);
      invalidate();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }, [invalidate]);

  useEffect(() => {
    void load();
    const changed = () => {
      invalidate();
      setStale(true);
    };
    const pricingListener = onEvent("pricing-updated", changed);
    const usageListener = onEvent("usage-updated", changed);
    return () => {
      pricingListener.then((unlisten) => unlisten());
      usageListener.then((unlisten) => unlisten());
    };
  }, [invalidate, load]);

  const dirty = saved !== null && JSON.stringify(rules) !== JSON.stringify(saved);
  const changeEditor = (next: PriceRuleEditor) => {
    invalidate();
    setEditor(next);
    setError("");
  };
  const stage = () => {
    if (!editor) return;
    const rule = priceRuleFromEditor(editor);
    if (!rule) {
      setError(t("priceRules.invalid"));
      return;
    }
    setRules((current) => current.some((item) => item.id === rule.id)
      ? current.map((item) => item.id === rule.id ? rule : item)
      : [...current, rule]);
    setEditor(null);
    setError("");
    invalidate();
  };
  const runPreview = async () => {
    const started = revision.current;
    setBusy(true);
    setError("");
    try {
      const result = await api.previewPriceRules(rules);
      if (started === revision.current) {
        setPreview(result);
        setStale(false);
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };
  const apply = async () => {
    if (!preview || editor || !dirty) return;
    setBusy(true);
    setError("");
    try {
      await api.savePriceRules(rules);
      setSaved(rules);
      invalidate();
      setStale(false);
    } catch (reason) {
      invalidate();
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone || new Date().toString().match(/GMT[+-]\d+/)?.[0] || "";

  return (
    <Card>
      <CardHeader className="flex-row items-center gap-2 space-y-0">
        <DollarSign className="h-4 w-4 text-muted-foreground" />
        <CardTitle>{t("priceRules.title")}</CardTitle>
      </CardHeader>
      <CardContent className="space-y-3">
        <p className="text-xs text-muted-foreground">{t("priceRules.desc")}</p>
        {!IN_TAURI && <p className="text-xs text-muted-foreground">{t("priceRules.demo")}</p>}
        {error && <p role="alert" className="break-words text-xs text-red-500">{t("priceRules.failed")}: {error}</p>}
        {saved === null ? (
          <Button variant="outline" size="sm" disabled={busy} onClick={() => void load()}>{busy ? t("priceRules.busy") : t("common.retry")}</Button>
        ) : (
          <>
            {rules.length === 0 && <p className="text-sm text-muted-foreground">{t("priceRules.empty")}</p>}
            {rules.map((rule) => (
              <div key={rule.id} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border p-3">
                <div className="min-w-0 flex-1 basis-60 text-sm">
                  <div className="break-all font-medium">{rule.model} {rule.agent && <span className="text-muted-foreground">· {rule.agent}</span>}</div>
                  <div className="break-all text-xs text-muted-foreground">{localPriceDate(rule.effectiveFromMs)} · {rule.pricing.kind === "alias" ? `${t("priceRules.alias")} → ${rule.pricing.targetModel}` : t("priceRules.custom")}</div>
                </div>
                <div className="flex gap-2">
                  <Button size="sm" variant="outline" disabled={busy} onClick={() => changeEditor(editorFor(rule))}>{t("priceRules.edit")}</Button>
                  <Button size="sm" variant="outline" disabled={busy} onClick={() => { setRules((current) => current.filter((item) => item.id !== rule.id)); setEditor(null); invalidate(); }}>{t("priceRules.delete")}</Button>
                </div>
              </div>
            ))}
            {!editor && (
              <div className="flex flex-wrap gap-2">
                <Button size="sm" variant="outline" disabled={busy} onClick={() => changeEditor(editorFor())}>{t("priceRules.add")}</Button>
                {unpricedModels.length > 0 && (
                  <select aria-label={t("priceRules.chooseUnpriced")} value="" disabled={busy} className="min-w-0 max-w-full rounded-md border border-border bg-background px-2 text-sm sm:max-w-64" onChange={(event) => { if (event.target.value) changeEditor(editorFor(undefined, event.target.value)); }}>
                    <option value="">{t("priceRules.chooseModel")}</option>
                    {unpricedModels.map((model) => <option key={model} value={model}>{model}</option>)}
                  </select>
                )}
              </div>
            )}
            {editor && (
              <div className="space-y-3 rounded-lg border border-border p-3">
                <div className="grid gap-3 sm:grid-cols-2">
                  <label className="space-y-1 text-xs">{t("priceRules.model")}<input className={inputClass} value={editor.model} onChange={(event) => changeEditor({ ...editor, model: event.target.value })} /></label>
                  <label className="space-y-1 text-xs">{t("priceRules.agent")}<input className={inputClass} value={editor.agent} onChange={(event) => changeEditor({ ...editor, agent: event.target.value })} /></label>
                  <label className="space-y-1 text-xs">{t("priceRules.date")}<input type="date" className={inputClass} value={editor.date} onChange={(event) => changeEditor({ ...editor, date: event.target.value })} /><span className="block text-muted-foreground">{t("priceRules.timezone", { zone })}</span></label>
                  <label className="space-y-1 text-xs">{t("priceRules.type")}<select className={inputClass} value={editor.kind} onChange={(event) => changeEditor({ ...editor, kind: event.target.value as PriceRuleEditor["kind"] })}><option value="alias">{t("priceRules.alias")}</option><option value="custom">{t("priceRules.custom")}</option></select></label>
                </div>
                {editor.kind === "alias" ? (
                  <label className="block space-y-1 text-xs">{t("priceRules.target")}<input className={inputClass} value={editor.targetModel} onChange={(event) => changeEditor({ ...editor, targetModel: event.target.value })} /></label>
                ) : (
                  <fieldset className="space-y-2"><legend className="text-xs font-medium">{t("priceRules.rates")}</legend><p className="text-xs text-muted-foreground">{t("priceRules.ratesDesc")}</p><div className="grid gap-3 sm:grid-cols-2">{rateFields.map(({ key, label }) => <label key={key} className="space-y-1 text-xs">{t(label)}<input type="number" min="0" step="any" className={inputClass} value={editor.rates[key]} onChange={(event) => changeEditor({ ...editor, rates: { ...editor.rates, [key]: event.target.value } })} /></label>)}</div></fieldset>
                )}
                <div className="flex gap-2"><Button size="sm" onClick={stage}>{t("priceRules.stage")}</Button><Button size="sm" variant="outline" onClick={() => { setEditor(null); setError(""); invalidate(); }}>{t("priceRules.cancel")}</Button></div>
              </div>
            )}
            {stale && <p role="status" className="text-xs text-muted-foreground">{t("priceRules.changed")}</p>}
            {preview && (
              <div role="status" className="grid gap-2 rounded-lg border border-border p-3 text-sm sm:grid-cols-2 lg:grid-cols-4">
                <div>
                  {t("priceRules.affected")}
                  <div className="font-medium">{preview.affectedRequests.toLocaleString()}</div>
                </div>
                <div>
                  {t("priceRules.previous")}
                  <div className="font-medium">${preview.previousCost.toFixed(4)}</div>
                </div>
                <div>
                  {t("priceRules.calculated")}
                  <div className="font-medium">${preview.calculatedCost.toFixed(4)}</div>
                </div>
                <div>
                  {t("priceRules.difference")}
                  <div className="font-medium">${(preview.calculatedCost - preview.previousCost).toFixed(4)}</div>
                </div>
              </div>
            )}
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="outline" disabled={busy || !dirty || !!editor} onClick={() => void runPreview()}>{t("priceRules.preview")}</Button>
              <Button size="sm" disabled={busy || !preview || !!editor || !dirty} onClick={() => void apply()}>{t("priceRules.apply")}</Button>
              <Button size="sm" variant="outline" disabled={busy || (!dirty && !editor)} onClick={() => { setRules(saved); setEditor(null); setError(""); invalidate(); }}>{t("priceRules.reset")}</Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
