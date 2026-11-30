import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";
import { api, IN_TAURI, onEvent } from "./api";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { legacyPlans, periodAt } from "./subscriptionPeriods";
export { periodAt } from "./subscriptionPeriods";

export interface SubscriptionTerms {
  name: string;
  monthlyUsd: number;
  agents: string[];
  renewalDay: number;
  effectiveAt: number;
}

export interface Subscription extends SubscriptionTerms {
  id: string;
  versions: SubscriptionTerms[];
  endedAt?: number;
}

export interface SubscriptionState {
  schemaVersion: number;
  revision: number;
  plans: Subscription[];
}

const STORAGE_KEY = "tokbar-subscriptions";

export function termsAt(subscription: Subscription, timestamp: number): SubscriptionTerms | undefined {
  return subscription.versions.filter((version) => version.effectiveAt <= timestamp)
    .sort((a, b) => b.effectiveAt - a.effectiveAt)[0];
}

interface SubscriptionsValue {
  subscriptions: Subscription[];
  ready: boolean;
  error: boolean;
  retry: () => void;
  add: (sub: Pick<Subscription, "name" | "monthlyUsd" | "agents">) => void;
  update: (id: string, patch: Partial<Pick<Subscription, "name" | "monthlyUsd" | "agents" | "renewalDay">>) => Promise<boolean>;
  remove: (id: string) => void;
}

const SubscriptionsContext = createContext<SubscriptionsValue>({
  subscriptions: [], ready: false, error: false, retry: () => {}, add: () => {}, update: async () => false, remove: () => {},
});

export function SubscriptionsProvider({ children }: { children: ReactNode }) {
  const [state, setState] = useState<SubscriptionState | null>(null);
  const [error, setError] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let cancelled = false;
    async function load() {
      try {
        setError(false);
        let loaded = await api.getSubscriptionState();
        if (!loaded) {
          const label = IN_TAURI ? getCurrentWebviewWindow().label : new URLSearchParams(location.search).get("window") ?? "main";
          if (label !== "main") return;
          const plans = legacyPlans(localStorage.getItem(STORAGE_KEY));
          try {
            loaded = await api.saveSubscriptionState(null, plans);
          } catch (error) {
            loaded = await api.getSubscriptionState();
            if (!loaded) throw error;
          }
        }
        if (!cancelled) setState(loaded);
      } catch (error) {
        console.error("Subscription load failed:", error);
        if (!cancelled) setError(true);
      }
    }
    void load();
    return () => { cancelled = true; };
  }, [attempt]);

  useEffect(() => {
    const reload = (event: StorageEvent) => {
      if (event.key === "tokbar-subscriptions-v2") setAttempt((value) => value + 1);
    };
    window.addEventListener("storage", reload);
    let stop: (() => void) | undefined;
    void onEvent("subscriptions-changed", () => setAttempt((value) => value + 1)).then((unlisten) => { stop = unlisten; });
    return () => { window.removeEventListener("storage", reload); stop?.(); };
  }, []);

  const mutate = useCallback(async (change: (plans: Subscription[]) => Subscription[]) => {
    try {
      const current = await api.getSubscriptionState();
      if (!current) throw new Error("Subscriptions have not migrated");
      const saved = await api.saveSubscriptionState(current.revision, change(current.plans));
      setState(saved);
      setError(false);
      return true;
    } catch (error) {
      console.error("Subscription save failed:", error);
      setError(true);
      return false;
    }
  }, []);

  const add = useCallback((sub: Pick<Subscription, "name" | "monthlyUsd" | "agents">) => {
    const terms = { ...sub, renewalDay: 1, effectiveAt: periodAt(Date.now(), 1).start };
    const id = crypto.randomUUID();
    void mutate((plans) => [...plans, { ...terms, id, versions: [terms] }]);
  }, [mutate]);
  const update = useCallback((id: string, patch: Partial<Pick<Subscription, "name" | "monthlyUsd" | "agents" | "renewalDay">>) => {
    return mutate((plans) => plans.map((plan) => {
      if (plan.id !== id) return plan;
      const current = termsAt(plan, Date.now()) ?? plan;
      const effectiveAt = periodAt(Date.now(), current.renewalDay).end;
      const previous = plan.versions.find((version) => version.effectiveAt === effectiveAt) ?? current;
      const next = { ...previous, ...patch, effectiveAt };
      return { ...plan, ...next, versions: [...plan.versions.filter((version) => version.effectiveAt !== effectiveAt), next] };
    }));
  }, [mutate]);
  const remove = useCallback((id: string) => {
    void mutate((plans) => plans.map((plan) => plan.id === id ? { ...plan, endedAt: periodAt(Date.now(), (termsAt(plan, Date.now()) ?? plan).renewalDay).end } : plan));
  }, [mutate]);

  return <SubscriptionsContext.Provider value={{
    subscriptions: state?.plans ?? [], ready: state !== null, error,
    retry: () => setAttempt((value) => value + 1), add, update, remove,
  }}>{children}</SubscriptionsContext.Provider>;
}

export function useSubscriptions() {
  return useContext(SubscriptionsContext);
}
