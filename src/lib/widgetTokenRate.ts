export function formatWidgetTokenRate(value: number): string {
  if (!Number.isFinite(value) || value < 0) return "—";
  const units: [number, string][] = [[1, ""], [1e3, "k"], [1e6, "M"], [1e9, "B"], [1e12, "T"]];
  let index = 0;
  while (index + 1 < units.length && value >= units[index + 1][0]) index++;
  if (index + 1 < units.length && Number((value / units[index][0]).toFixed(1)) >= 1_000) index++;
  const scaled = value / units[index][0];
  if (scaled >= 1_000) return value.toExponential(1).replace("e+", "e");
  return `${Number(scaled.toFixed(1))}${units[index][1]}`;
}
