import { useCallback, useEffect, useRef, useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import { type ConfirmRead, OverlappingWrites, withWrites } from "../lib/acknowledged-writes.ts";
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
  beginObservation?: () => (rows: GraphDocument[], missing?: string[]) => void,
  confirmDispute?: ConfirmRead,
) {
  // A manual health refresh briefly reports "checking". They do not invalidate
  // authenticated data or restart the current search.
  const connected = connection !== "offline";
  const [revision, setRevision] = useState<{ recheckOf?: symbol }>({});
  const recheck = useCallback((observation: symbol) => setRevision({ recheckOf: observation }), []);
  const owner = JSON.stringify([collection, query]);
  const [running, setRunning] = useState(false);
  const edited = useRef(editedKey);
  edited.current = editedKey;
  const observe = useRef(beginObservation);
  observe.current = beginObservation;
  const confirm = useRef(confirmDispute);
  confirm.current = confirmDispute;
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
    // The same search again, after a retry or a reconnect, leaves its rows on
    // screen until the new ones are there: an open editor stays open. While
    // the server is unreachable they stay too.
    const repeated = shown.current?.owner === owner && shown.current.api === api;
    if (!repeated) settle(undefined);
    if (!query || !connected) return;
    let active = true;
    setRunning(true);
    const own: AwaitedSearch = { api, collection, writes: new OverlappingWrites() };
    let observed: ReturnType<NonNullable<typeof beginObservation>> | undefined;
    const observation = Symbol();
    // Only the automatic repeat of this exact result spends its retry.
    // A changed query, reconnect or manual retry gets a fresh observation.
    const rechecked = repeated && revision.recheckOf === shown.current?.observation;
    let checking: string | undefined;
    // Missing keys already reported: an early showing is not repeated.
    const reportedMissing = new Set<string>();
    // `unsettled`: shown before these keys' confirmations land. Each shows no
    // more than the screen already shows of it, so the early rows never
    // carry a version the pending read could prove outdated or deleted.
    const show = (result: CollectionSearchResult, unsettled?: ReadonlySet<string>) => {
      if (!active) return;
      // Wait for the full result if an overlapping read already answered.
      if (result.pending && own.writes.needsConfirmation(query)) return;
      // The searched key. A version that a write or a confirmed read left
      // meanwhile is its exact hit, also when this result missed the key: the
      // miss can be the older answer. While answers about the key disagree
      // and no read has confirmed one, only an open editor keeps its version;
      // a disputed miss and a failed confirmation cannot close it.
      const editor = edited.current?.();
      const editing = editor === query;
      const unconfirmed = own.writes.unconfirmed(query);
      const recorded = own.writes.rows.get(query);
      const exact = own.writes.rows.has(query)
        ? recorded && (editing || !unconfirmed)
          ? recorded
          : undefined
        : editing && (unconfirmed || result.disputedKey === query)
          ? shown.current?.result.documents.find((doc) => doc._key === query)
          : undefined;
      let missingKeys = result.missingKeys?.filter(
        (key) => (key !== query || !exact) && !own.writes.rows.get(key),
      );
      let rows = exact
        ? result.documents.map((doc) => (doc._key === query ? exact : doc))
        : result.documents;
      if (exact && !rows.includes(exact)) rows = [exact, ...rows];
      let documents = withWrites(rows, own.writes.rows).filter(
        (doc) => !missingKeys?.includes(doc._key),
      );
      let exactKey = exact ? query : result.exactKey;
      if (unsettled?.size) {
        const before = (key: string) =>
          shown.current?.result.documents.find((doc) => doc._key === key);
        documents = documents.flatMap((doc) => {
          if (!unsettled.has(doc._key)) return [doc];
          const held = before(doc._key);
          return held ? [held] : [];
        });
        const held = unsettled.has(query) ? before(query) : undefined;
        if (held && !documents.includes(held)) documents = [held, ...documents];
        if (unsettled.has(query)) exactKey = held ? query : undefined;
        missingKeys = missingKeys?.filter((key) => !unsettled.has(key));
      }
      // A retry can lose a text match while the operator starts editing
      // it during another key's confirmation. Keep the current editor on
      // both displays unless an exact read or write proved it missing.
      const moved =
        repeated &&
        editor &&
        !missingKeys?.includes(editor) &&
        !documents.some((doc) => doc._key === editor)
          ? shown.current?.result.documents.find((doc) => doc._key === editor)
          : undefined;
      if (moved) documents.push(moved);
      // Only fresh results supersede a pending read. A retry can retain
      // earlier rows and a late text result can repeat the initial exact hit.
      const prior = new Set(shown.current?.result.documents);
      const lost = missingKeys?.filter((key) => !reportedMissing.has(key));
      for (const key of lost ?? []) reportedMissing.add(key);
      observed?.(
        documents.filter((doc) => !prior.has(doc) && !own.writes.rows.has(doc._key)),
        lost,
      );
      settle({
        owner,
        observation,
        rechecked,
        api,
        collection,
        result: { ...result, documents, exactKey, missingKeys },
        unsettled,
      });
      if (moved && checking !== moved._key) {
        checking = moved._key;
        void confirm.current?.(checking);
      }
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
      observed = observe.current?.();
      // The exact-key document shows (and a ?doc= link opens it) while the
      // text search is still running; the full result replaces it.
      void search()
        .then(async (result) => {
          if (!active) return;
          // A slow confirmation holds back only the keys it is to settle.
          await own.writes.reconcile(
            result.documents,
            result.missingKeys,
            result.disputedKey,
            confirm.current,
            (unsettled) => show(result, unsettled),
          );
          show(result);
        })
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
    observation: result ? settled?.observation : undefined,
    /** Keys this result holds back until a read confirms them. */
    unsettled: result ? settled?.unsettled : undefined,
    searching: Boolean(query && connected && (!result || result.pending || running)),
    retry: () => setRevision({}),
    recheck,
    rechecked: Boolean(result && settled?.rechecked),
    /** Another answer said the document is stored in a version not read yet:
     * a result still to come confirms the key before showing it. */
    dispute: (key: string, confirm: ConfirmRead) => {
      const search = awaiting.current;
      if (search?.collection === collection && search.api === api)
        search.writes.dispute(key, confirm);
    },
    /** Shows an acknowledged write: the stored document, or null once it is
     * deleted. A result still to come shows it too. The search on screen may
     * have started while the write was under way: what counts is that it
     * reads the same collection through the same client. */
    applyWrite: (key: string, document: GraphDocument | null, confirm?: ConfirmRead) => {
      const reads = (search: SearchSource | undefined) =>
        search?.collection === collection && search.api === api;
      if (reads(awaiting.current)) awaiting.current?.writes.record(key, document, confirm);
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
  writes: OverlappingWrites;
}

interface SettledSearch extends SearchSource {
  owner: string;
  /** One search, including both displays and updates by local writes. */
  observation: symbol;
  rechecked: boolean;
  result: CollectionSearchResult;
  /** Keys held back until a read confirms them; the full result follows. */
  unsettled?: ReadonlySet<string>;
}
