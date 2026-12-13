import { useCallback, useRef } from "react";
import type { CogniGraphApi } from "../api/client.ts";

/**
 * Binds a write's completion to the view it started in. Call the returned
 * function when a write starts; the predicate it returns stays true while
 * the screen still shows the same collection through the same API client.
 *
 * The collection route reuses its component, so a response that arrives
 * after a move to another collection would otherwise change the new view,
 * which may hold a document with the same key. Such a write keeps its server
 * effect; only its changes to the screen are dropped.
 */
export function useViewOrigin(collection: string, api: CogniGraphApi) {
  const view = useRef({ collection, api });
  view.current = { collection, api };
  return useCallback(() => {
    const origin = view.current;
    return () => view.current.collection === origin.collection && view.current.api === origin.api;
  }, []);
}
