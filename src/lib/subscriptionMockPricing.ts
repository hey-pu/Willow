import type { CostMode, DailyRow } from "./api";

export function subscriptionMockRows(rows: DailyRow[], mode: CostMode): DailyRow[] {
  return rows.map((row) => {
    const factor = mode === "calculate" ? (row.date < "2026-10-15" ? 2 : 3) : mode === "display" ? 0.5 : 1;
    return { ...row, cost: row.cost * factor };
  });
}
