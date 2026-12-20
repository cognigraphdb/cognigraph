import { useEffect, useRef } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import type { GraphDocument } from "../types.ts";

type Outcome = "written" | "conflict" | { missing: GraphDocument };
type Listener = (collection: string, key: string, outcome: Outcome) => void;

const listeners = new WeakMap<CogniGraphApi, Set<Listener>>();

/** Tells the screen now shown, if any, that a write made in an earlier visit
 * was acknowledged or refused because the input changed. */
export function reportLateWrite(
  api: CogniGraphApi,
  collection: string,
  key: string,
  outcome: Outcome = "written",
) {
  for (const listener of listeners.get(api) ?? []) listener(collection, key, outcome);
}

/** Calls the latest `listener` for each late write made through this client. */
export function useLateWrites(api: CogniGraphApi, listener: Listener) {
  const latest = useRef(listener);
  latest.current = listener;
  useEffect(() => {
    const own: Listener = (collection, key, outcome) => latest.current(collection, key, outcome);
    const registered = listeners.get(api) ?? new Set();
    listeners.set(api, registered.add(own));
    return () => {
      registered.delete(own);
    };
  }, [api]);
}
