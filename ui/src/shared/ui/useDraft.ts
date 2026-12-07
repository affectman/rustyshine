import { useState } from "react";

export function useDraft<T>(latest: T) {
  const [held, setHeld] = useState<{ value: T }>();
  const base = held ? held.value : latest;
  const key = JSON.stringify(base);
  const stale = held !== undefined && key !== JSON.stringify(latest);
  const edit = () => setHeld((current) => current ?? { value: latest });
  const reload = () => setHeld(undefined);
  return { base, key, stale, edit, reload };
}
