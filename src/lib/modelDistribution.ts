import type { ModelRow, ModelSourceRow } from "./api";
import { agentLabel, hashString, modelDisplayNames } from "./format.ts";

export function modelDistribution(
  models: Array<ModelRow | ModelSourceRow>,
  metric: "cost" | "totalTokens" | "tokens",
  otherLabel: string,
  limit = 8,
) {
  const field = metric === "tokens" ? "totalTokens" : metric;
  const names = modelDisplayNames(models.map((row) =>
    "rawModelId" in row ? row.rawModelId : row.model,
  ));
  const rows = models.map((row) => {
    const sourceRow = "rawModelId" in row;
    const rawModelId = sourceRow ? row.rawModelId : row.model;
    const identity = sourceRow ? JSON.stringify([row.agent, rawModelId]) : rawModelId;
    const name = sourceRow && row.displayName
      ? row.displayName
      : names.get(rawModelId) ?? rawModelId;
    return {
      identity,
      rawModelId,
      source: sourceRow ? row.agent : null,
      name,
      value: row[field],
    };
  });
  const duplicateNames = new Map<string, number>();
  for (const row of rows) {
    duplicateNames.set(row.name, (duplicateNames.get(row.name) ?? 0) + 1);
  }
  const sorted = rows
    .filter((row) => row.value > 0)
    .sort((left, right) =>
      right.value - left.value || left.identity.localeCompare(right.identity),
    );
  const slices = sorted.slice(0, limit).map((row) => {
    const name = row.source
      ? `${row.name} · ${agentLabel(row.source)}`
      : row.name;
    const distinguish = (duplicateNames.get(row.name) ?? 0) > 1 && row.source
      ? `${name} · ${row.rawModelId}`
      : name;
    return {
      key: `model:${row.source ? row.identity : row.rawModelId}`,
      name: distinguish,
      value: row.value,
      color: `hsl(${hashString(row.identity) % 360} 68% 58%)`,
    };
  });
  const other = sorted.slice(limit).reduce((sum, row) => sum + row.value, 0);
  if (other > 0) {
    slices.push({
      key: "other",
      name: otherLabel,
      value: other,
      color: "var(--muted-foreground)",
    });
  }
  return slices;
}
