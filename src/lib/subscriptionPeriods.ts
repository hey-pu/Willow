export function periodAt(timestamp: number, day: number): { start: number; end: number } {
  const date = new Date(timestamp);
  const boundary = (year: number, month: number) => {
    const last = new Date(year, month + 1, 0).getDate();
    return new Date(year, month, Math.min(day, last)).getTime();
  };
  const year = date.getFullYear();
  let month = date.getMonth();
  let start = boundary(year, month);
  if (timestamp < start) {
    month -= 1;
    start = boundary(year, month);
  }
  return { start, end: boundary(year, month + 1) };
}
import type { Subscription, SubscriptionTerms } from "./subscriptions";

export interface SubscriptionPeriodRow {
  plan: Subscription;
  terms: SubscriptionTerms;
  start: number;
  end: number;
}

export function subscriptionRowsForMonth(
  plans: Subscription[],
  timestamp: number,
  now: number,
): SubscriptionPeriodRow[] {
  const date = new Date(timestamp);
  const monthStart = new Date(date.getFullYear(), date.getMonth(), 1).getTime();
  const monthEnd = new Date(date.getFullYear(), date.getMonth() + 1, 1).getTime();
  const result: SubscriptionPeriodRow[] = [];
  for (const plan of plans) {
    const versions = [...plan.versions].sort((first, second) => first.effectiveAt - second.effectiveAt);
    let cursor = monthStart;
    while (cursor < monthEnd && cursor <= now && (plan.endedAt == null || cursor < plan.endedAt)) {
      const effectiveVersions = versions.filter((version) => version.effectiveAt <= cursor);
      const terms = effectiveVersions[effectiveVersions.length - 1];
      const nextVersion = versions.find((version) => version.effectiveAt > cursor)?.effectiveAt ?? Infinity;
      if (!terms) {
        cursor = nextVersion;
        continue;
      }
      const period = periodAt(cursor, terms.renewalDay);
      const end = Math.min(period.end, nextVersion, plan.endedAt ?? Infinity);
      if (end <= cursor) break;
      result.push({ plan, terms, start: Math.max(period.start, terms.effectiveAt), end });
      cursor = end;
    }
  }
  return result;
}

export async function calculateSubscriptionValues(
  plans: Subscription[],
  rows: SubscriptionPeriodRow[],
  getOverview: (params: {
    sinceMs: number;
    untilMs: number;
    costMode: "calculate";
    subscriptionRoi: true;
  }) => Promise<{ byAgent: { agent: string; cost: number }[] }>,
): Promise<number[]> {
  const activeTerms = (plan: Subscription, timestamp: number) => {
    if (plan.endedAt != null && timestamp >= plan.endedAt) return undefined;
    return plan.versions.filter((version) => version.effectiveAt <= timestamp)
      .sort((first, second) => second.effectiveAt - first.effectiveAt)[0];
  };
  return Promise.all(rows.map(async (row) => {
    const points = new Set([row.start, row.end]);
    for (const plan of plans) {
      for (const version of plan.versions) {
        if (version.effectiveAt > row.start && version.effectiveAt < row.end) points.add(version.effectiveAt);
      }
      if (plan.endedAt && plan.endedAt > row.start && plan.endedAt < row.end) points.add(plan.endedAt);
      let cursor = row.start;
      while (cursor < row.end) {
        const terms = activeTerms(plan, cursor);
        const next = terms ? periodAt(cursor, terms.renewalDay).end : row.end;
        if (next <= cursor || next >= row.end) break;
        points.add(next);
        cursor = next;
      }
    }
    const boundaries = [...points].sort((first, second) => first - second);
    const segments = await Promise.all(boundaries.slice(0, -1).map(async (start, index) => {
      const end = boundaries[index + 1];
      const overview = await getOverview({ sinceMs: start, untilMs: end, costMode: "calculate", subscriptionRoi: true });
      const active = plans.flatMap((plan) => {
        const terms = activeTerms(plan, start);
        return terms ? [terms] : [];
      });
      return row.terms.agents.reduce((sum, agent) => {
        const covering = active.filter((terms) => terms.agents.includes(agent));
        const weight = allocationWeight(row.terms.monthlyUsd, covering.map((terms) => terms.monthlyUsd));
        return sum + (overview.byAgent.find((item) => item.agent === agent)?.cost ?? 0) * weight;
      }, 0);
    }));
    return segments.reduce((sum, value) => sum + value, 0);
  }));
}

export function allocationWeight(fee: number, coveringFees: number[]): number {
  if (coveringFees.length === 0) return 0;
  const total = coveringFees.reduce((sum, value) => sum + value, 0);
  return total > 0 ? fee / total : 1 / coveringFees.length;
}

export function legacyPlans(raw: string | null): Subscription[] {
  if (raw === null) return [];
  const parsed: unknown = JSON.parse(raw);
  if (!Array.isArray(parsed)) throw new Error("Invalid legacy subscriptions");
  return parsed.map((value) => {
    if (!value || typeof value !== "object") throw new Error("Invalid legacy subscription");
    const item = value as Record<string, unknown>;
    if (typeof item.id !== "string" || typeof item.name !== "string" ||
        typeof item.monthlyUsd !== "number" || !Number.isFinite(item.monthlyUsd) || item.monthlyUsd < 0) {
      throw new Error("Invalid legacy subscription");
    }
    const agents = Array.isArray(item.agents) ? item.agents : typeof item.agent === "string" ? [item.agent] : [];
    if (!agents.every((agent) => typeof agent === "string")) throw new Error("Invalid subscription agents");
    const terms = { name: item.name, monthlyUsd: item.monthlyUsd, agents: agents as string[], renewalDay: 1, effectiveAt: 0 };
    return { id: item.id, ...terms, versions: [terms] };
  });
}
