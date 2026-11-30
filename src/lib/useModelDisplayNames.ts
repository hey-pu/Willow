import { useEffect, useState } from "react";
import { IN_TAURI, onEvent } from "./api";
import { MODEL_DISPLAY_NAMES_STORAGE_KEY } from "./modelDisplayNames";

export function useModelDisplayNameRevision() {
  const [revision, setRevision] = useState(0);

  useEffect(() => {
    let disposed = false;
    const changed = () => {
      if (!disposed) setRevision((current) => current + 1);
    };
    const unlisten = onEvent("model-display-names-changed", changed);
    const onStorage = (event: StorageEvent) => {
      if (!IN_TAURI && event.key === MODEL_DISPLAY_NAMES_STORAGE_KEY) changed();
    };
    window.addEventListener("storage", onStorage);
    return () => {
      disposed = true;
      window.removeEventListener("storage", onStorage);
      void unlisten.then((stop) => stop());
    };
  }, []);

  return [revision, () => setRevision((current) => current + 1)] as const;
}
