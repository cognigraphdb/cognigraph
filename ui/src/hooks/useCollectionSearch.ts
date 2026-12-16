import { useCallback, useEffect, useRef, useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import { withWrites } from "../lib/acknowledged-writes.ts";
import {
  type CollectionSearchResult,
  loadCollectionSearch,
  repeatedSearch,
} from "../lib/collection-search.ts";
import type { ConnectionStatus, GraphDocument } from "../types.ts";

export function useCollectionSearch(
  api: CogniGraphApi,
  collection: string,
  query: string,
  connection: ConnectionStatus,
  /** The document open in the editor: a repeated search keeps it. */
  editedKey?: () => string | undefined,
) {
  // A manual health refresh briefly reports "checking". They do not invalidate
  // authenticated data or restart the current search.
  const connected = connection !== "offline";
  const [revision, setRevision] = useState(0);
  const owner = JSON.stringify([collection, query]);
  const [running, setRunning] = useState(false);
  const edited = useRef(editedKey);
  edited.current = editedKey;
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
  // biome-ignore lint/correctness/useExhaustiveDependencies: `revision` repeats the search.
  useEffect(() => {
    // The same search again, after a retry or a reconnect, leaves its rows on
    // screen until the new ones are there: an open editor stays open. While
    // the server is unreachable they stay too.
    const repeated = shown.current?.owner === owner && shown.current.api === api;
    if (!repeated) settle(undefined);
    if (!query || !connected) return;
    let active = true;
    setRunning(true);
    const own: AwaitedSearch = { api, collection, writes: new Map() };
    const show = (result: CollectionSearchResult) => {
      if (!active) return;
      const missingKeys = result.missingKeys?.filter((key) => !own.writes.get(key));
      const documents = withWrites(result.documents, own.writes).filter(
        (doc) => !missingKeys?.includes(doc._key),
      );
      settle({ owner, api, collection, result: { ...result, documents, missingKeys } });
    };
    const search = async () => {
      if (!repeated) return loadCollectionSearch(api, collection, query, show);
      // The exact-key document alone would take the other rows away.
      const result = await loadCollectionSearch(api, collection, query);
      const before = () => shown.current?.result;
      return repeatedSearch(api, collection, before, result, () =>
        active ? edited.current?.() : undefined,
      );
    };
    // Every end of the search: its last result, its failure, its cancellation.
    const release = () => {
      if (active) setRunning(false);
      active = false;
      own.writes.clear();
      if (awaiting.current === own) awaiting.current = undefined;
    };
    const timer = setTimeout(() => {
      awaiting.current = own;
      // The exact-key document shows (and a ?doc= link opens it) while the
      // text search is still running; the full result replaces it.
      void search()
        .then(show)
        .catch((error: unknown) =>
          show({
            ...(repeated && shown.current
              ? shown.current.result
              : { documents: [], textLimitReached: false }),
            pending: false,
            errors: [error instanceof Error ? error.message : "Search response could not be read"],
          }),
        )
        .finally(release);
    }, 300);
    return () => {
      clearTimeout(timer);
      release();
    };
  }, [api, collection, query, connected, owner, revision, settle]);
  const result =
    query && settled?.owner === owner && settled.api === api ? settled.result : undefined;
  return {
    result,
    searching: Boolean(query && connected && (!result || result.pending || running)),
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
      const missingKeys = current.result.missingKeys?.filter((missing) => missing !== key);
      settle({ ...current, result: { ...current.result, documents, missingKeys } });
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
