import assert from "node:assert/strict";
import { test } from "node:test";
import { priceRuleFromEditor } from "../src/lib/pricingRules.ts";

const editor = () => ({
  id: "rule-1",
  model: " model ",
  agent: "",
  date: "2026-03-08",
  kind: "custom",
  targetModel: "",
  rates: {
    inputPerMillion: "0",
    outputPerMillion: "1.5",
    cacheReadPerMillion: "0",
    cacheWrite5mPerMillion: "2",
    cacheWrite1hPerMillion: "3",
  },
});

test("custom rates accept zero and use local midnight", () => {
  const rule = priceRuleFromEditor(editor());
  assert.equal(rule.model, "model");
  assert.equal(rule.agent, null);
  assert.equal(rule.pricing.inputPerMillion, 0);
  assert.equal(rule.effectiveFromMs, new Date(2026, 2, 8).getTime());
});

test("custom rates reject missing, negative and non-finite values", () => {
  for (const value of ["", "-1", "Infinity", "NaN"]) {
    const draft = editor();
    draft.rates.cacheReadPerMillion = value;
    assert.equal(priceRuleFromEditor(draft), null);
  }
});

test("alias requires a model, target, and valid calendar date", () => {
  const draft = { ...editor(), kind: "alias", targetModel: " target ", agent: " codex " };
  assert.equal(priceRuleFromEditor(draft).pricing.targetModel, "target");
  assert.equal(priceRuleFromEditor(draft).agent, "codex");
  assert.equal(priceRuleFromEditor({ ...draft, model: " " }), null);
  assert.equal(priceRuleFromEditor({ ...draft, targetModel: " " }), null);
  assert.equal(priceRuleFromEditor({ ...draft, date: "2026-02-30" }), null);
});
