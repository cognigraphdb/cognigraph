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
  beginObservation?: () => (
    rows: GraphDocument[],
    missing?: string[],
    lost?: ReadonlySet<string>,
  ) => void,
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
  // A confirmation can outlive the request that launched it. Its authority
  // ends on cancellation (including disconnect), not on normal completion.
  const currentSearch = useRef(Symbol());
  useEffect(() => {
    // The same search again, after a retry or a reconnect, leaves its rows on
    // screen until the new ones are there: an open editor stays open. While
    // the server is unreachable they stay too.
    const repeated = shown.current?.owner === owner && shown.current.api === api;
    if (!repeated) settle(undefined);
    // Even while offline an operator can request a gated document read.
    // Reconnecting starts a new search and supersedes those reads too.
    const observation = Symbol();
    // A read begun on the ordinary page also predates the next search.
    // Keep the page stable across health checks, even after clearing a query.
    if (!query) return;
    currentSearch.current = observation;
    const invalidate = () => {
      currentSearch.current = Symbol();
    };
    if (!connected) return invalidate;
    let active = true;
    setRunning(true);
    const own: AwaitedSearch = { api, collection, writes: new OverlappingWrites() };
    // Protect an existing warning even during the debounce before requests start.
    awaiting.current = own;
    let observed: ReturnType<NonNullable<typeof beginObservation>> | undefined;

    // Only the automatic repeat of this exact result spends its retry.
    // A changed query, reconnect or manual retry gets a fresh observation.
    const rechecked = repeated && revision.recheckOf === shown.current?.observation;
    // A GET that landed during this search can predate it. Only a write
    // receipt or a confirmation asked for after this result settles a lost hit.
    const needsRead = (key: string) =>
      !own.writes.rows.has(key) || own.writes.needsConfirmation(key);
    const unresolved = (key: string) =>
      own.checking === key ? shown.current?.unverifiedEditor === key : needsRead(key);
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
      // An editor can be open before the repeat or opened while a different
      // hit is being confirmed. Show unrelated rows immediately. Keep the
      // draft and ask the screen to confirm its row through the same read
      // that gates Generate. Only an observed version or deletion settles it.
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
      const previous = shown.current;
      const prior = new Set(previous?.result.documents);
      // A failed branch reuses the same row objects. Reusing the display
      // cannot verify a key that was lost by the preceding search.
      const held = new Set(unsettled);
      for (const doc of documents) {
        if (
          prior.has(doc) &&
          (previous?.unsettled?.has(doc._key) || previous?.unverifiedEditor === doc._key)
        )
          held.add(doc._key);
      }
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
        unsettled: held.size ? held : undefined,
        unverifiedEditor: moved && unresolved(moved._key) ? moved._key : undefined,
      });
      if (moved && needsRead(moved._key) && own.checking !== moved._key) {
        own.checking = moved._key;
        void confirm.current?.(moved._key);
      }
    };
    const search = async () => {
      if (!repeated) return loadCollectionSearch(api, collection, query, show);
      // The exact-key document alone would take the other rows away.
      const result = await loadCollectionSearch(api, collection, query);
      if (!active) return result;
      own.answered = observation;
      const previous = shown.current;
      const prior = previous?.result;
      const merged = repeatedSearch(prior, result);
      // The old rows remain actionable while any disputed result waits.
      // Gate every lost key, including a different row selected in that window.
      if (previous) {
        const present = new Set(merged.documents.map((doc) => doc._key));
        const lost = new Set(
          previous.result.documents
            .map((doc) => doc._key)
            .filter((key) => !present.has(key) && needsRead(key)),
        );
        if (lost.size) {
          observed?.([], undefined, lost);
          settle({ ...previous, unsettled: new Set([...(previous.unsettled ?? []), ...lost]) });
        }
      }
      // When all text hits drop out together there may be no new rows
      // or confirmed deletions to publish. Leave the other hits available
      // for a draft switch until the current editor's read settles. show()
      // checks whichever editor is active then, including a second draft.
      const editor = edited.current?.();
      if (
        active &&
        editor &&
        confirm.current &&
        !merged.documents.length &&
        prior &&
        prior.documents.length > 1 &&
        prior.documents.some((doc) => doc._key === editor) &&
        !prior.documents.some((doc) => merged.missingKeys?.includes(doc._key)) &&
        needsRead(editor)
      ) {
        own.checking = editor;
        if (shown.current) settle({ ...shown.current, unverifiedEditor: editor });
        await confirm.current(editor);
      }
      return merged;
    };
    // Every end of the search: its last result, its failure, its cancellation.
    const release = () => {
      if (active) setRunning(false);
      active = false;
      own.writes.clear();
      if (awaiting.current === own) awaiting.current = undefined;
    };
    const timer = setTimeout(() => {
      own.started = true;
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
      invalidate();
      clearTimeout(timer);
      release();
    };
  }, [api, collection, query, connected, owner, revision, settle]);
  const result =
    query && settled?.owner === owner && settled.api === api ? settled.result : undefined;
  return {
    result,
    unverifiedEditor: result ? settled?.unverifiedEditor : undefined,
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
    /** Capture when the GET starts. A reply can outlive a whole search. */
    readObservation: () => {
      const search = currentSearch.current;
      return {
        answered: awaiting.current?.answered,
        cancelled: () => search !== currentSearch.current,
      };
    },
    /** A reply to a canceled lookup is only a preview for the same
     * unverified editor while its new search waits. It cannot remove a
     * row, confirm a key, or override the new result. */
    preview: (key: string, document: GraphDocument) => {
      const current = shown.current;
      const pending = awaiting.current;
      if (
        !pending ||
        pending.answered ||
        current?.owner !== owner ||
        current.api !== api ||
        current.unverifiedEditor !== key
      )
        return;
      const documents = withWrites(current.result.documents, new Map([[key, document]]));
      settle({ ...current, result: { ...current.result, documents } });
    },
    /** Shows an acknowledged write: the stored document, or null once it is
     * deleted. A result still to come shows it too. The search on screen may
     * have started while the write was under way: what counts is that it
     * reads the same collection through the same client. `stale` marks a read
     * that began under a search since replaced: it is shown, but with or
     * without a search pending it settles no lost hit and no editor. */
    applyWrite: (
      key: string,
      document: GraphDocument | null,
      confirm?: ConfirmRead,
      readObservation?: symbol,
      stale = false,
    ) => {
      const reads = (search: SearchSource | undefined) =>
        search?.collection === collection && search.api === api;
      const pending = awaiting.current;
      const overlapping =
        confirm && pending && (!pending.answered || readObservation !== pending.answered);
      const unproven = stale || overlapping;
      if (pending?.started && reads(pending))
        pending.writes.record(key, document, overlapping ? confirm : undefined);
      const current = shown.current;
      if (!current || !reads(current)) return !unproven;
      const documents = withWrites(current.result.documents, new Map([[key, document]]));
      const missingKeys = current.result.missingKeys?.filter((missing) => missing !== key);
      // A lookup from the preceding search can still land while the next
      // search is waiting for text. It cannot settle the next result.
      const unsettled = current.unsettled && new Set(current.unsettled);
      if (!unproven) unsettled?.delete(key);
      settle({
        ...current,
        unsettled: unsettled?.size ? unsettled : undefined,
        unverifiedEditor:
          current.unverifiedEditor === key && !unproven ? undefined : current.unverifiedEditor,
        result: { ...current.result, documents, missingKeys },
      });
      return !unproven;
    },
  };
}

interface SearchSource {
  api: CogniGraphApi;
  collection: string;
}

interface AwaitedSearch extends SearchSource {
  writes: OverlappingWrites;
  checking?: string;
  started?: boolean;
  answered?: symbol;
}

interface SettledSearch extends SearchSource {
  owner: string;
  /** One search, including both displays and updates by local writes. */
  observation: symbol;
  unverifiedEditor?: string;
  rechecked: boolean;
  result: CollectionSearchResult;
  /** Keys held back until a read confirms them; the full result follows. */
  unsettled?: ReadonlySet<string>;
}
