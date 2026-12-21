import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, type CogniGraphApi } from "../api/client.ts";
import { type ConfirmRead, OverlappingWrites, withWrites } from "../lib/acknowledged-writes.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { type PageRows, pageTotal, readCollectionPage } from "../lib/collection-paging.ts";
import type { GraphDocument, JsonObject } from "../types.ts";

interface PageRequest {
  page: number;
  pageSize: number;
  connected: boolean;
  /** A search is on screen instead: the page is not read. */
  searching: boolean;
  /** The document to keep on screen when a change moves its row to another
   * page: one that is being edited or that the operator chose. A row that
   * was only selected with its page does not move the reader. */
  followedKey?: () => string | undefined;
  /** Read an inspector row that left the page while confirming another key. */
  confirmMoved?: ConfirmRead;
  createdKey?: string;
  /** A refresh already read the destination page. */
  onPage: (page: number) => void;
  beginObservation?: () => (rows: GraphDocument[], missing?: string[]) => void;
  /** Rows were read from the server. `unsettled`: keys held back until a
   * read confirms them; the full rows follow. */
  onLoaded: (
    documents: GraphDocument[],
    offPage?: GraphDocument,
    unsettled?: ReadonlySet<string>,
  ) => void;
}

interface PageSource {
  api: CogniGraphApi;
  collection: string;
}

function pageOwner(collection: string, page: number, size: number, revision: number) {
  return JSON.stringify([collection, page, size, revision]);
}

/** The document with this key that was last shown with the page. */
function heldDocument(page: LoadedPage | undefined, key: string) {
  if (page?.offPage?._key === key) return page.offPage;
  return page?.documents.find((document) => document._key === key);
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
  const [reading, setReading] = useState(false);
  const [error, setError] = useState("");
  // The writes acknowledged while the page is being read, as in a search:
  // the rows may have been read before them.
  const awaiting = useRef<PageSource & { writes: OverlappingWrites }>(undefined);
  const refreshed = useRef(refreshes);
  const disconnected = useRef(false);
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
    ) {
      setReading(false);
      return;
    }
    // A refresh, or the first read after the server was unreachable, reads
    // the rows on screen again without taking them away: a document open in
    // the editor stays open.
    const quiet =
      (refreshed.current !== refreshes || disconnected.current) &&
      shown.current?.owner === owner &&
      shown.current.api === api;
    refreshed.current = refreshes;
    disconnected.current = !connected;
    if (!connected || searching) {
      setReading(false);
      return;
    }
    let active = true;
    const own = { api, collection, writes: new OverlappingWrites() };
    awaiting.current = own;
    const release = () => {
      active = false;
      own.writes.clear();
      if (awaiting.current === own) awaiting.current = undefined;
    };
    setError("");
    setReading(true);
    if (!quiet) settle(undefined);
    const read = async (at: number) => {
      const offset = (at - 1) * pageSize;
      const { results, next_offset } = await api.getExact<{
        results: JsonObject[];
        next_offset?: number | null;
      }>(
        `/documents?collection=${encodeURIComponent(collection)}&limit=${pageSize}&offset=${offset}`,
      );
      return {
        rows: results,
        hasNext: next_offset === undefined ? undefined : next_offset !== null,
      };
    };
    const observed = latest.current.beginObservation?.();
    void readCollectionPage(page, read, () => active)
      .then(async (result) => {
        if (!active || !result) return;
        // A late deletion can shift a row backwards. Concurrent inserts can
        // move it forwards, even during a retry. Bound page reads to the
        // neighbours, then resolve larger moves by key outside the table.
        let offPage: GraphDocument | undefined;
        let offPageKey: string | undefined;
        let missing: string | undefined;
        let retained = false;
        // A new selection can itself have moved while a neighbour was in
        // flight. Reuse the same reads for the latest selection.
        const adjacent = new Map<number, PageRows<JsonObject>>();
        while (quiet && active) {
          const key = latest.current.followedKey?.();
          if (key === undefined || result.rows.some((row) => row._key === key)) break;
          if (!heldDocument(shown.current, key) && latest.current.createdKey !== key) break;
          const stillSelected = () => active && latest.current.followedKey?.() === key;
          const neighbours = [];
          if (result.page > 1) neighbours.push(result.page - 1);
          if (result.rows.length === pageSize && result.page === page) neighbours.push(page + 1);
          // These reads only look for the document in the inspector. If one
          // fails, the page that was read is shown all the same.
          for (const at of neighbours) {
            const neighbour =
              adjacent.get(at) ??
              (await read(at).catch((): PageRows<JsonObject> => ({ rows: [] })));
            adjacent.set(at, neighbour);
            if (!stillSelected() || own.writes.rows.get(key) === null) break;
            if (neighbour.rows.some((row) => row._key === key)) {
              result = { page: at, ...neighbour };
              break;
            }
          }
          if (stillSelected() && !result.rows.some((row) => row._key === key)) {
            let stored: GraphDocument | undefined;
            let unread = false;
            const lookup = !own.writes.rows.has(key) || own.writes.needsConfirmation(key);
            if (lookup) {
              try {
                const exact = await api.getExact<JsonObject>(
                  `/documents/${encodeURIComponent(collection)}/${encodeURIComponent(key)}`,
                );
                stored = normalizeDocument(exact, collection);
              } catch (error) {
                // Not known to be gone: keep what is in the inspector. The
                // screen itself keeps a document that was just created.
                unread = !(error instanceof ApiError && error.status === 404);
                if (unread) stored = heldDocument(shown.current, key);
              }
            }
            if (stillSelected()) {
              // Compare the actual lookup with any exact read that completed
              // while it was waiting, before applying the acknowledged version.
              offPageKey = key;
              retained = unread || !lookup;
              offPage = stored;
              if (!stored && !retained) missing = key;
            }
          }
          if (stillSelected()) break;
        }
        if (!active) return;
        const answer = result;
        const rows = answer.rows.map((item) => normalizeDocument(item, collection));
        let checking: string | undefined;
        // What was reported as read, so an early showing is not repeated.
        const reported = new Set<GraphDocument | string>();
        // `unsettled`: shown before these keys' confirmations land. Each shows
        // no more than the screen already shows of it, so the early rows never
        // carry a version the pending read could prove outdated or deleted.
        const present = (unsettled?: ReadonlySet<string>) => {
          let shownOffPage = offPage;
          let kept = retained;
          if (offPageKey && own.writes.rows.has(offPageKey)) {
            shownOffPage = own.writes.rows.get(offPageKey) ?? undefined;
            kept = true;
          }
          let documents = withWrites(rows, own.writes.rows);
          let gone = missing;
          if (unsettled?.size) {
            const before = (key: string) =>
              shown.current?.owner === owner ? heldDocument(shown.current, key) : undefined;
            documents = documents.flatMap((doc) => {
              if (!unsettled.has(doc._key)) return [doc];
              const held = before(doc._key);
              return held ? [held] : [];
            });
            if (offPageKey && unsettled.has(offPageKey)) {
              shownOffPage = before(offPageKey);
              kept = true;
            }
            if (gone && unsettled.has(gone)) gone = undefined;
          }
          // The operator may have opened a different document during
          // reconciliation. Its absence from a page says nothing about a
          // deletion. Keep it in the inspector until the exact read answers.
          const followed = quiet ? latest.current.followedKey?.() : undefined;
          const moved =
            followed && followed !== offPageKey && !documents.some((doc) => doc._key === followed)
              ? heldDocument(shown.current, followed)
              : undefined;
          const inspector = moved ?? shownOffPage;
          const destination = pageOwner(collection, answer.page, pageSize, revision);
          // Change the offset and its rows in one render. An intermediate
          // empty page would unmount the inspector and lose a surviving draft.
          if (answer.page !== page) {
            corrected.current = destination;
            latest.current.onPage(answer.page);
          }
          settle({
            owner: destination,
            api,
            collection,
            documents,
            offPage: inspector,
            hasNext: answer.hasNext,
          });
          // A failed exact lookup keeps the inspector open without confirming
          // the cached document still exists.
          const fresh = rows.filter(
            (row) =>
              !own.writes.rows.has(row._key) && !unsettled?.has(row._key) && !reported.has(row),
          );
          if (shownOffPage && !kept && !reported.has(shownOffPage)) fresh.push(shownOffPage);
          const lost =
            gone && !own.writes.rows.has(gone) && !reported.has(gone) ? [gone] : undefined;
          for (const item of [...fresh, ...(lost ?? [])]) reported.add(item);
          observed?.(fresh, lost);
          latest.current.onLoaded(documents, inspector, unsettled);
          if (moved && checking !== moved._key) {
            checking = moved._key;
            void latest.current.confirmMoved?.(checking);
          }
        };
        // A slow confirmation holds back only the keys it is to settle. A
        // read that moved to another page waits for it: showing that page
        // first would end this read before its confirmations land.
        await own.writes.reconcile(
          offPage && !retained ? [...rows, offPage] : rows,
          missing ? [missing] : undefined,
          undefined,
          undefined,
          answer.page === page
            ? (unsettled) => {
                if (active) present(unsettled);
              }
            : undefined,
        );
        if (!active) return;
        present();
      })
      .catch((cause: Error) => {
        if (active) setError(`Documents: ${cause.message}`);
      })
      .finally(() => {
        if (active) setReading(false);
        release();
      });
    return release;
  }, [api, collection, connected, page, pageSize, searching, owner, refreshes, revision, settle]);

  // The catalog and the list can observe different commits.
  const [countRequest, setCountRequest] = useState<{ search?: symbol }>({});
  const [total, setTotal] = useState<{
    collection: string;
    count?: number;
    request: typeof countRequest;
  }>();
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refreshes` reads the count again.
  useEffect(() => {
    if (!connected) return;
    let active = true;
    api
      .get<{ collections: Array<{ name: string; count: number }> }>("/collections")
      .then(({ collections }) => {
        if (!active) return;
        setTotal({
          collection,
          request: countRequest,
          count: collections.find((c) => c.name === collection)?.count,
        });
      })
      .catch(() => {
        if (active) setTotal({ collection, request: countRequest });
      });
    return () => {
      active = false;
    };
  }, [api, collection, connected, countRequest, refreshes]);

  const currentPage =
    loaded?.owner === owner && loaded.api === api && !searching ? loaded : undefined;
  const countSettled = total?.collection === collection;
  const catalog = countSettled ? total.count : undefined;
  // A recount without a tag (a confirmation, a create) is read after the
  // tagged search was observed, so it answers for that search too. Dropping
  // the tag would leave the search's excess without a recheck or warning.
  const readCount = useCallback(
    (search?: symbol) => setCountRequest((current) => ({ search: search ?? current.search })),
    [],
  );
  return {
    documents: currentPage?.documents ?? [],
    offPage: currentPage?.offPage,
    hasNext: currentPage?.hasNext,
    countSettled,
    // A confirmation can request another count in the same render that
    // publishes this one. Retain the completed read's tag as evidence,
    // but only the latest request may trigger an automatic retry.
    observedSearch: countSettled ? total.request.search : undefined,
    countedSearch: countSettled && total.request === countRequest ? countRequest.search : undefined,
    total: currentPage
      ? pageTotal(
          catalog,
          (page - 1) * pageSize + currentPage.documents.length,
          currentPage.hasNext,
        )
      : catalog,
    /** The page is being read and there is no row to show meanwhile. */
    loading: reading && !currentPage?.documents.length,
    error,
    /** Reads the page again from empty: after a change that moves its rows. */
    reload: () => setRevision((current) => current + 1),
    /** Reads the count again. Adding to it would count a document twice that
     * was already stored when the count was last read. */
    recount: () => {
      // The create receipt supersedes any earlier end-of-list observation.
      const current = shown.current;
      if (current?.api === api && current.collection === collection) {
        settle({ ...current, hasNext: undefined });
      }
      readCount();
    },
    /** Reads the count again and nothing else: rows read just now showed a
     * document the count may not include. */
    readCount,
    /** Another answer said the document is stored in a version not read yet:
     * a page still to come confirms the key before showing it. */
    dispute: (key: string, confirm: ConfirmRead) => {
      const source = awaiting.current;
      if (source?.collection === collection && source.api === api)
        source.writes.dispute(key, confirm);
    },
    /** Retry in place if rows are still shown. A first load has no draft to keep. */
    refresh: () => setRefreshes((current) => current + 1),
    /** Shows an acknowledged write: the stored document, or null once deleted. */
    applyWrite: (key: string, document: GraphDocument | null, confirm?: ConfirmRead) => {
      const reads = (source: PageSource | undefined) =>
        source?.collection === collection && source.api === api;
      if (reads(awaiting.current)) awaiting.current?.writes.record(key, document, confirm);
      const current = shown.current;
      if (!current || !reads(current)) return;
      const documents = withWrites(current.documents, new Map([[key, document]]));
      const offPage = current.offPage?._key === key ? (document ?? undefined) : current.offPage;
      settle({ ...current, documents, offPage });
    },
  };
}

interface LoadedPage extends PageSource {
  hasNext?: boolean;
  offPage?: GraphDocument;
  owner: string;
  documents: GraphDocument[];
}
