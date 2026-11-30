import type { PrimaryMetric, ProjectRow } from "./api";

export function isPrimaryMetric(value: unknown): value is PrimaryMetric {
  return value === "tokens" || value === "cost";
}

export function primaryMetricValue(row: { cost: number; totalTokens: number }, metric: PrimaryMetric): number {
  return metric === "tokens" ? row.totalTokens : row.cost;
}

export function rankProjects(rows: ProjectRow[], metric: PrimaryMetric = "cost", limit = 20): ProjectRow[] {
  return [...rows].sort((left, right) => {
    const difference = primaryMetricValue(right, metric) - primaryMetricValue(left, metric);
    return difference || (left.project < right.project ? -1 : left.project > right.project ? 1 : 0);
  }).slice(0, Math.max(0, limit));
}
