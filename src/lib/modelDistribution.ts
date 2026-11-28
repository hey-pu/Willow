import type { ModelRow } from "./api";
import { hashString, modelDisplayNames } from "./format.ts";

export function modelDistribution(
  models: ModelRow[],
  metric: "cost" | "totalTokens",
  otherLabel: string,
  limit = 8,
) {
  const names = modelDisplayNames(models.map((row) => row.model));
  const sorted = models
    .filter((row) => row[metric] > 0)
    .sort((a, b) => {
      const difference = b[metric] - a[metric];
      if (difference !== 0 || a.model === b.model) return difference;
      return a.model < b.model ? -1 : 1;
    });
  const slices = sorted.slice(0, limit).map((row) => ({
    key: `model:${row.model}`,
    name: names.get(row.model) ?? row.model,
    value: row[metric],
    color: `hsl(${hashString(row.model) % 360} 68% 58%)`,
  }));
  const other = sorted.slice(limit).reduce((sum, row) => sum + row[metric], 0);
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
