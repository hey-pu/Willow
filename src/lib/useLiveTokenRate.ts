import { useSyncExternalStore } from "react";
import { api, onEvent } from "./api";
import { createLiveTokenRateStore } from "./liveTokenRate";

const store = createLiveTokenRateStore({
  read: () => api.getLiveTokenRate(),
  now: () => Date.now(),
  isVisible: () => !document.hidden,
  everySecond: (callback) => {
    const timer = window.setInterval(callback, 1_000);
    return () => window.clearInterval(timer);
  },
  onUsage: (callback) => {
    const unlisten = onEvent("usage-updated", callback);
    return () => { void unlisten.then((stop) => stop()); };
  },
  onShow: (callback) => {
    window.addEventListener("focus", callback);
    window.addEventListener("pageshow", callback);
    document.addEventListener("visibilitychange", callback);
    return () => {
      window.removeEventListener("focus", callback);
      window.removeEventListener("pageshow", callback);
      document.removeEventListener("visibilitychange", callback);
    };
  },
});

export function useLiveTokenRate() {
  const state = useSyncExternalStore(store.subscribe, store.getSnapshot);
  return { ...state, reload: store.refresh };
}
