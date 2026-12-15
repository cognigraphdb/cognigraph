import { useCallback, useEffect, useRef, useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import { withWrites } from "../lib/acknowledged-writes.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { readCollectionPage } from "../lib/collection-paging.ts";
import type { GraphDocument, JsonObject } from "../types.ts";

interface PageRequest {
  page: number;
  pageSize: number;
  connected: boolean;
  /** A search is on screen instead: the page is not read. */
  searching: boolean;
  /** The page is empty and an earlier one is to be shown. */
  onPage: (page: number) => void;
  /** Rows were read from the server. */
  onLoaded: (documents: GraphDocument[]) => void;
}

interface PageSource {
  api: CogniGraphApi;
  collection: string;
}

function pageOwner(collection: string, page: number, size: number, revision: number) {
  return JSON.stringify([collection, page, size, revision]);
}

/** One page of a collection in server order, and the collection's size. */
export function useCollectionPage(api: CogniGraphApi, collection: string, request: PageRequest) {
  const { page, pageSize, connected, searching } = request;
  const latest = useRef(request);
  latest.current = request;

  const [revision, setRevision] = useState(0);
  const [refreshes, setRefreshes] = useState(0);
  const owner = pageOwner(collection, page, pageSize, revision);
  const [loaded, setLoaded] = useState<LoadedPage>();
  // What `loaded` was last set to. A write that finds no rows shown sets no
  // state, which would keep its document until the next render.
  const shown = useRef<LoadedPage>(undefined);
  const settle = useCallback((next: LoadedPage | undefined) => {
    shown.current = next;
    setLoaded(next);
  }, []);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  // The writes acknowledged while the page is being read, as in a search:
  // the rows may have been read before them.
  const awaiting = useRef<PageSource & { writes: Map<string, GraphDocument | null> }>(undefined);
  const refreshed = useRef(refreshes);
  const corrected = useRef<string>(undefined);

  useEffect(() => {
    // The correction already read the destination page. Consume this once,
    // so a later visit or a concurrent refresh still gets a fresh read.
    const correction = corrected.current;
    corrected.current = undefined;
    if (
      correction === owner &&
      shown.current?.api === api &&
      refreshed.current === refreshes &&
      connected &&
      !searching
    )
      return;
    // A refresh reads the rows on screen again without taking them away: a
    // document open in the editor stays open.
    const quiet = refreshed.current !== refreshes && shown.current?.owner === owner;
    refreshed.current = refreshes;
    if (!connected || searching) {
      setLoading(false);
      return;
    }
    let active = true;
    const own = { api, collection, writes: new Map<string, GraphDocument | null>() };
    awaiting.current = own;
    const release = () => {
      active = false;
      own.writes.clear();
      if (awaiting.current === own) awaiting.current = undefined;
    };
    setError("");
    if (!quiet) {
      setLoading(true);
      settle(undefined);
    }
    void readCollectionPage(
      page,
      async (at) => {
        const offset = (at - 1) * pageSize;
        const { results } = await api.getExact<{ results: JsonObject[] }>(
          `/documents?collection=${encodeURIComponent(collection)}&limit=${pageSize}&offset=${offset}`,
        );
        return results;
      },
      () => active,
    )
      .then((result) => {
        if (!active || !result) return;
        const rows = result.rows.map((item) => normalizeDocument(item, collection));
        const documents = withWrites(rows, own.writes);
        const destination = pageOwner(collection, result.page, pageSize, revision);
        // Change the offset and its rows in one render. An intermediate
        // empty page would unmount the inspector and lose a surviving draft.
        if (result.page !== page) {
          corrected.current = destination;
          latest.current.onPage(result.page);
        }
        settle({ owner: destination, api, collection, documents });
        latest.current.onLoaded(documents);
      })
      .catch((cause: Error) => {
        if (active) setError(`Documents: ${cause.message}`);
      })
      .finally(() => {
        if (active) setLoading(false);
        release();
      });
    return release;
  }, [api, collection, connected, page, pageSize, searching, owner, refreshes, revision, settle]);

  // The collection's true size comes from the catalog — the page shows at
  // most `pageSize` documents, and the heading must not conflate the two.
  const [total, setTotal] = useState<{ collection: string; count?: number }>();
  const [counts, setCounts] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `counts` and `refreshes` read the count again.
  useEffect(() => {
    if (!connected) return;
    let active = true;
    api
      .get<{ collections: Array<{ name: string; count: number }> }>("/collections")
      .then(({ collections }) => {
        if (!active) return;
        setTotal({ collection, count: collections.find((c) => c.name === collection)?.count });
      })
      .catch(() => {
        if (active) setTotal(undefined);
      });
    return () => {
      active = false;
    };
  }, [api, collection, connected, counts, refreshes]);

  return {
    documents: loaded?.owner === owner ? loaded.documents : [],
    total: total?.collection === collection ? total.count : undefined,
    loading,
    error,
    /** Reads the page again from empty: after a change that moves its rows. */
    reload: () => setRevision((current) => current + 1),
    /** Reads the count again. Adding to it would count a document twice that
     * was already stored when the count was last read. */
    recount: () => setCounts((current) => current + 1),
    /** Reads rows and count again behind the rows on screen. */
    refresh: () => setRefreshes((current) => current + 1),
    /** Shows an acknowledged write: the stored document, or null once deleted. */
    applyWrite: (key: string, document: GraphDocument | null) => {
      const reads = (source: PageSource | undefined) =>
        source?.collection === collection && source.api === api;
      if (reads(awaiting.current)) awaiting.current?.writes.set(key, document);
      const current = shown.current;
      if (!current || !reads(current)) return;
      const documents = withWrites(current.documents, new Map([[key, document]]));
      settle({ ...current, documents });
    },
  };
}

interface LoadedPage extends PageSource {
  owner: string;
  documents: GraphDocument[];
}
