import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { api, IN_TAURI, onEvent, type PrimaryMetric } from "./api";
import { isPrimaryMetric } from "./primaryMetricValue";

const PrimaryMetricContext = createContext<{
  metric: PrimaryMetric;
  ready: boolean;
  setMetric: (metric: PrimaryMetric) => Promise<void>;
}>({ metric: "tokens", ready: false, setMetric: async () => {} });

export function PrimaryMetricProvider({ children }: { children: ReactNode }) {
  const [metric, setMetricState] = useState<PrimaryMetric>("tokens");
  const [ready, setReady] = useState(false);
  const revision = useRef(0);
  useEffect(() => {
    let disposed = false;
    const apply = (value: unknown) => {
      if (disposed || !isPrimaryMetric(value)) return;
      revision.current += 1;
      setMetricState(value);
    };
    const unlisten = onEvent<PrimaryMetric>("primary-metric-changed", ({ payload }) => apply(payload));
    const read = async () => {
      const requestRevision = ++revision.current;
      try {
        await unlisten;
        const saved = await api.getPrimaryMetric();
        if (!disposed && revision.current === requestRevision && isPrimaryMetric(saved)) setMetricState(saved);
      } catch (error) {
        console.error("get_primary_metric failed:", error);
      } finally {
        if (!disposed) setReady(true);
      }
    };
    const onShow = () => { if (!document.hidden) void read(); };
    const onStorage = (event: StorageEvent) => {
      if (!IN_TAURI && event.key === "tokbar-primary-metric") apply(event.newValue ?? "tokens");
    };
    void read();
    window.addEventListener("focus", onShow);
    document.addEventListener("visibilitychange", onShow);
    window.addEventListener("storage", onStorage);
    return () => {
      disposed = true;
      window.removeEventListener("focus", onShow);
      document.removeEventListener("visibilitychange", onShow);
      window.removeEventListener("storage", onStorage);
      void unlisten.then((off) => off());
    };
  }, []);
  const setMetric = useCallback(async (next: PrimaryMetric) => {
    await api.setPrimaryMetric(next);
    revision.current += 1;
    setMetricState(next);
  }, []);
  return <PrimaryMetricContext.Provider value={{ metric, ready, setMetric }}>{children}</PrimaryMetricContext.Provider>;
}

export function usePrimaryMetric() { return useContext(PrimaryMetricContext); }
