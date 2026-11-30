import type { PriceRule } from "./api";

export type RateKey = "inputPerMillion" | "outputPerMillion" | "cacheReadPerMillion" | "cacheWrite5mPerMillion" | "cacheWrite1hPerMillion";
export type PriceRuleEditor = {
  id: string;
  model: string;
  agent: string;
  date: string;
  kind: "alias" | "custom";
  targetModel: string;
  rates: Record<RateKey, string>;
};

export function localPriceDate(timestamp: number): string {
  const date = new Date(timestamp);
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
}

export function priceRuleFromEditor(editor: PriceRuleEditor): PriceRule | null {
  const date = new Date(`${editor.date}T00:00:00`);
  if (!editor.model.trim() || !editor.date || !Number.isFinite(date.getTime()) || localPriceDate(date.getTime()) !== editor.date) return null;
  const base = { id: editor.id, model: editor.model.trim(), agent: editor.agent.trim() || null, effectiveFromMs: date.getTime() };
  if (editor.kind === "alias") {
    if (!editor.targetModel.trim()) return null;
    return { ...base, pricing: { kind: "alias", targetModel: editor.targetModel.trim() } };
  }
  const values = Object.values(editor.rates);
  if (values.length !== 5 || values.some((value) => value.trim() === "" || !Number.isFinite(Number(value)) || Number(value) < 0)) return null;
  return {
    ...base,
    pricing: {
      kind: "custom",
      inputPerMillion: Number(editor.rates.inputPerMillion),
      outputPerMillion: Number(editor.rates.outputPerMillion),
      cacheReadPerMillion: Number(editor.rates.cacheReadPerMillion),
      cacheWrite5mPerMillion: Number(editor.rates.cacheWrite5mPerMillion),
      cacheWrite1hPerMillion: Number(editor.rates.cacheWrite1hPerMillion),
    },
  };
}
