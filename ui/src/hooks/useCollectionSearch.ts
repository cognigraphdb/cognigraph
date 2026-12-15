import { useCallback, useEffect, useRef, useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import { withWrites } from "../lib/acknowledged-writes.ts";
import { type CollectionSearchResult, loadCollectionSearch } from "../lib/collection-search.ts";
import type { ConnectionStatus, GraphDocument } from "../types.ts";

export function useCollectionSearch(
  api: CogniGraphApi,
  collection: string,
  query: string,
  connection: ConnectionStatus,
) {
  // A manual health refresh briefly reports "checking". They do not invalidate
  // authenticated data or restart the current search.
  const connected = connection !== "offline";
  const [revision, setRevision] = useState(0);
  const owner = JSON.stringify([collection, query, revision]);
  const [settled, setSettled] = useState<SettledSearch>();
  // What `settled` was last set to. A write that finds nothing shown sets no
  // state: React would keep the update, and the document in it, until the next
  // render.
  const shown = useRef<SettledSearch>(undefined);
  const settle = useCallback((next: SettledSearch | undefined) => {
    shown.current = next;
    setSettled(next);
  }, []);
  // The writes acknowledged while a search's requests are out. A result that
  // arrives later may have been read before them, so they are applied to it:
  // a late text result never restores a version older than a save, or a
  // document that was deleted. Nothing is kept once no result is awaited.
  const awaiting = useRef<AwaitedSearch>(undefined);
  useEffect(() => {
    settle(undefined);
    if (!query || !connected) return;
    let active = true;
    const own: AwaitedSearch = { api, collection, writes: new Map() };
    const show = (result: CollectionSearchResult) => {
      if (!active) return;
      const documents = withWrites(result.documents, own.writes);
      settle({ owner, api, collection, result: { ...result, documents } });
    };
    // Every end of the search: its last result, its failure, its cancellation.
    const release = () => {
      active = false;
      own.writes.clear();
      if (awaiting.current === own) awaiting.current = undefined;
    };
    const timer = setTimeout(() => {
      awaiting.current = own;
      // The exact-key document shows (and a ?doc= link opens it) while the
      // text search is still running; the full result replaces it.
      void loadCollectionSearch(api, collection, query, show)
        .then(show)
        .catch((error: unknown) =>
          show({
            documents: [],
            textLimitReached: false,
            errors: [error instanceof Error ? error.message : "Search response could not be read"],
          }),
        )
        .finally(release);
    }, 300);
    return () => {
      clearTimeout(timer);
      release();
    };
  }, [api, collection, query, connected, owner, settle]);
  const result =
    query && connected && settled?.owner === owner && settled.api === api
      ? settled.result
      : undefined;
  return {
    result,
    searching: Boolean(query && connected && (!result || result.pending)),
    retry: () => setRevision((current) => current + 1),
    /** Shows an acknowledged write: the stored document, or null once it is
     * deleted. A result still to come shows it too. The search on screen may
     * have started while the write was under way: what counts is that it
     * reads the same collection through the same client. */
    applyWrite: (key: string, document: GraphDocument | null) => {
      const reads = (search: SearchSource | undefined) =>
        search?.collection === collection && search.api === api;
      if (reads(awaiting.current)) awaiting.current?.writes.set(key, document);
      const current = shown.current;
      if (!current || !reads(current)) return;
      const documents = withWrites(current.result.documents, new Map([[key, document]]));
      settle({ ...current, result: { ...current.result, documents } });
    },
  };
}

interface SearchSource {
  api: CogniGraphApi;
  collection: string;
}

interface AwaitedSearch extends SearchSource {
  writes: Map<string, GraphDocument | null>;
}

interface SettledSearch extends SearchSource {
  owner: string;
  result: CollectionSearchResult;
}
