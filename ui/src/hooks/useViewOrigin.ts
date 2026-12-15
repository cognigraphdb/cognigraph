import { useCallback, useRef } from "react";
import type { CogniGraphApi } from "../api/client.ts";

/** A write, or a read that shows a document's stored version, under way. */
export interface DocumentRequest {
  /** The screen still shows the collection the request was made in. */
  onScreen: () => boolean;
  /** Another write of the same document was acknowledged since this request
   * began. Its answer may be the older version of the two. */
  overtaken: () => boolean;
  /** Records that the server acknowledged this write. */
  acknowledge: () => void;
}

/**
 * Binds a request's completion to the view it started in. Call the returned
 * function when a write starts, with the document's key if it has one yet;
 * `onScreen` stays true while the screen still
 * shows the same collection through the same API client.
 *
 * The collection route reuses its component, so a response that arrives
 * after a move to another collection would otherwise change the new view,
 * which may hold a document with the same key. Such a write keeps its server
 * effect; only its changes to the screen are dropped.
 *
 * Two writes of one document can also be answered out of order. `overtaken`
 * tells the later answer that its document may not be the stored one.
 */
export function useViewOrigin(collection: string, api: CogniGraphApi) {
  const view = useRef({ collection, api });
  view.current = { collection, api };
  // Acknowledged writes by document.
  const acknowledged = useRef(new Map<string, number>());
  return useCallback((key?: string): DocumentRequest => {
    const origin = view.current;
    const document = JSON.stringify([origin.collection, key]);
    const count = () => acknowledged.current.get(document) ?? 0;
    const before = count();
    return {
      onScreen: () =>
        view.current.collection === origin.collection && view.current.api === origin.api,
      overtaken: () => count() !== before,
      acknowledge: () => {
        acknowledged.current.set(document, count() + 1);
      },
    };
  }, []);
}
