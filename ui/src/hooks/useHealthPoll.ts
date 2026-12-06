import { useCallback, useEffect, useRef, useState } from "react";
import { settledHealth } from "../lib/poll-state.ts";
import type { HealthSnapshot } from "../types.ts";

type HealthSource = { health(): Promise<HealthSnapshot> };

/** Server health, read now and every `interval` milliseconds. A background
 * poll changes state only when the health it reads changed, so the visible
 * screen is not rendered again for nothing. `refresh`, for a refresh the
 * user asked for, shows "checking" while it runs. A poll is not started
 * while one for the same server is still pending, and an answer about a
 * server the console has since left is dropped. */
export function useHealthPoll(api: HealthSource, interval = 15_000) {
  const [health, setHealth] = useState<HealthSnapshot>({ status: "checking" });
  const current = useRef(api);
  const pending = useRef<HealthSource | undefined>(undefined);
  current.current = api;

  const poll = useCallback(async () => {
    if (pending.current === api) return;
    pending.current = api;
    try {
      const next = await api.health();
      if (current.current === api) setHealth((shown) => settledHealth(shown, next));
    } finally {
      if (pending.current === api) pending.current = undefined;
    }
  }, [api]);

  const refresh = useCallback(async () => {
    setHealth((shown) => ({ ...shown, status: "checking" }));
    await poll();
  }, [poll]);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(poll, interval);
    return () => window.clearInterval(timer);
  }, [refresh, poll, interval]);

  return { health, refresh };
}
