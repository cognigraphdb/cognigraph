import { useEffect, useRef } from "react";
import type { CogniGraphApi } from "../api/client.ts";

type Listener = (collection: string, key: string) => void;

const listeners = new WeakMap<CogniGraphApi, Set<Listener>>();

/** Tells the screen now shown, if any, that a write made in an earlier visit
 * was acknowledged. That visit's component may be gone. */
export function reportLateWrite(api: CogniGraphApi, collection: string, key: string) {
  for (const listener of listeners.get(api) ?? []) listener(collection, key);
}

/** Calls the latest `listener` for each late write made through this client. */
export function useLateWrites(api: CogniGraphApi, listener: Listener) {
  const latest = useRef(listener);
  latest.current = listener;
  useEffect(() => {
    const own: Listener = (collection, key) => latest.current(collection, key);
    const registered = listeners.get(api) ?? new Set();
    listeners.set(api, registered.add(own));
    return () => {
      registered.delete(own);
    };
  }, [api]);
}
