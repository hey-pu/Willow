export function formatCacheRatio(value: number | null | undefined, unknown: string): string {
  return value == null ? unknown : `${(value * 100).toFixed(1)}%`;
}

export function formatCacheSavings(value: number | null | undefined, unknown: string): string {
  if (value == null) return unknown;
  const amount = Math.abs(value);
  const formatted = amount >= 1000
    ? `$${(amount / 1000).toFixed(2)}k`
    : `$${amount.toFixed(amount > 0 && amount < 0.01 ? 4 : 2)}`;
  return `${value < 0 ? "−" : ""}${formatted}`;
}
