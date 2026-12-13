import { useEffect, useRef, useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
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
  const [settled, setSettled] = useState<{
    owner: string;
    api: CogniGraphApi;
    result: CollectionSearchResult;
  }>();
  // The writes acknowledged during this search, in order. A result that
  // arrives later was read before them, so they are applied to it again:
  // a late text result never restores a version older than a save, or a
  // document that was deleted.
  const writes = useRef<{ owner: string; updates: DocumentsUpdate[] }>({ owner, updates: [] });
  useEffect(() => {
    setSettled(undefined);
    const own = { owner, updates: [] as DocumentsUpdate[] };
    writes.current = own;
    if (!query || !connected) return;
    let active = true;
    const withWrites = (result: CollectionSearchResult): CollectionSearchResult => ({
      ...result,
      documents: own.updates.reduce((documents, update) => update(documents), result.documents),
    });
    const timer = setTimeout(() => {
      // The exact-key document shows (and a ?doc= link opens it) while the
      // text search is still running; the full result replaces it.
      const early = (result: CollectionSearchResult) => {
        if (active) setSettled({ owner, api, result: withWrites(result) });
      };
      void loadCollectionSearch(api, collection, query, early)
        .then((result) => {
          if (active) setSettled({ owner, api, result: withWrites(result) });
        })
        .catch((error: unknown) => {
          if (active)
            setSettled({
              owner,
              api,
              result: {
                documents: [],
                textLimitReached: false,
                errors: [
                  error instanceof Error ? error.message : "Search response could not be read",
                ],
              },
            });
        });
    }, 300);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [api, collection, query, connected, owner]);
  const result =
    query && connected && settled?.owner === owner && settled.api === api
      ? settled.result
      : undefined;
  return {
    result,
    searching: Boolean(query && connected && (!result || result.pending)),
    retry: () => setRevision((current) => current + 1),
    updateDocuments: (update: DocumentsUpdate) => {
      if (writes.current.owner === owner) writes.current.updates.push(update);
      setSettled((current) =>
        current?.owner === owner && current.api === api
          ? {
              ...current,
              result: { ...current.result, documents: update(current.result.documents) },
            }
          : current,
      );
    },
  };
}

type DocumentsUpdate = (documents: GraphDocument[]) => GraphDocument[];
