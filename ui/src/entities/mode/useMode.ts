import { useCallback, useEffect, useState } from "react";

/** "Просто" shows presets and the hardware passport; "Вручную" every parameter.
    A per-browser preference: storage can be unavailable, so it falls back to simple. */
export type Mode = "simple" | "manual";
const key = "rustyshine-mode";

function read(): Mode {
  try {
    return localStorage.getItem(key) === "manual" ? "manual" : "simple";
  } catch {
    return "simple";
  }
}

export function useMode() {
  const [mode, setMode] = useState<Mode>(read);
  useEffect(() => {
    const sync = (event: StorageEvent) => {
      if (event.key === key) setMode(read());
    };
    addEventListener("storage", sync);
    return () => removeEventListener("storage", sync);
  }, []);
  const change = useCallback((next: Mode) => {
    setMode(next);
    try {
      localStorage.setItem(key, next);
    } catch {
      // The choice still holds for this page.
    }
  }, []);
  return [mode, change] as const;
}
