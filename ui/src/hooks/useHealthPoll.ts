import { useCallback, useEffect, useState } from "react";
import { settledHealth } from "../lib/poll-state.ts";
import type { HealthSnapshot } from "../types.ts";

/** Server health, read now and every `interval` milliseconds. A background
 * poll changes state only when the health it reads changed, so the visible
 * screen is not rendered again for nothing. `refresh`, for a refresh the
 * user asked for, shows "checking" while it runs. */
export function useHealthPoll(api: { health(): Promise<HealthSnapshot> }, interval = 15_000) {
  const [health, setHealth] = useState<HealthSnapshot>({ status: "checking" });

  const poll = useCallback(async () => {
    const next = await api.health();
    setHealth((current) => settledHealth(current, next));
  }, [api]);

  const refresh = useCallback(async () => {
    setHealth((current) => ({ ...current, status: "checking" }));
    await poll();
  }, [poll]);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(poll, interval);
    return () => window.clearInterval(timer);
  }, [refresh, poll, interval]);

  return { health, refresh };
}
