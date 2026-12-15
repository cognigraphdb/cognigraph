import { useCallback, useEffect, useRef } from "react";
import type { CogniGraphApi } from "../api/client.ts";

/** A write, or a read that shows a document's stored version, under way. */
export interface DocumentRequest {
  /** The screen is still in the visit the request was made in. */
  onScreen: () => boolean;
  /** Another write of the same document was acknowledged since this request
   * began. Its answer may be the older version of the two. */
  overtaken: () => boolean;
  /** Records that the server acknowledged this write. */
  acknowledge: () => void;
}

/** One visit to a collection: from showing it until showing something else. */
interface Visit {
  collection: string;
  api: CogniGraphApi;
  /** Acknowledged writes by document key. */
  acknowledged: Map<string, number>;
}

const visit = (collection: string, api: CogniGraphApi): Visit => ({
  collection,
  api,
  acknowledged: new Map(),
});

/**
 * Binds a request's completion to the visit it started in. Call the returned
 * function when a write starts, with the document's key if it has one yet;
 * `onScreen` stays true until the screen shows another collection, uses
 * another API client or closes.
 *
 * The collection route reuses its component, so a response that arrives
 * after a move to another collection would otherwise change the new view,
 * which may hold a document with the same key. A return to the collection is
 * a new visit too: it loaded its rows and count again, before or after the
 * write was stored, so a late answer may already be counted or may be older
 * than what it shows. Such a write keeps its server effect and is reported
 * as a late write (`useLateWrites`) instead of being applied.
 *
 * Two writes of one document can also be answered out of order. `overtaken`
 * tells the later answer that its document may not be the stored one.
 */
export function useViewOrigin(collection: string, api: CogniGraphApi) {
  const view = useRef<Visit>(undefined);
  if (view.current?.collection !== collection || view.current.api !== api) {
    view.current = visit(collection, api);
  }
  useEffect(
    () => () => {
      view.current = view.current && visit(view.current.collection, view.current.api);
    },
    [],
  );
  return useCallback((key = ""): DocumentRequest => {
    const origin = view.current;
    const count = () => origin?.acknowledged.get(key) ?? 0;
    const before = count();
    return {
      onScreen: () => view.current === origin,
      overtaken: () => count() !== before,
      acknowledge: () => {
        origin?.acknowledged.set(key, count() + 1);
      },
    };
  }, []);
}
