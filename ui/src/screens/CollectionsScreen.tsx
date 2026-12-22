import { Button, Spin } from "antd";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useParams, useSearchParams } from "react-router";
import { ApiError, type CogniGraphApi } from "../api/client.ts";
import { useAccess } from "../components/AccessBoundary.tsx";
import { CollectionToolbar } from "../components/CollectionToolbar.tsx";
import { DocumentDialog } from "../components/DocumentDialog.tsx";
import { DocumentInspector } from "../components/DocumentInspector.tsx";
import { DocumentTable } from "../components/DocumentTable.tsx";
import { ErrorAlert } from "../components/ErrorAlert.tsx";
import { useCollectionPage } from "../hooks/useCollectionPage.ts";
import { useCollectionSearch } from "../hooks/useCollectionSearch.ts";
import { reportLateWrite, useLateWrites } from "../hooks/useLateWrites.ts";
import { type DocumentRequest, useViewOrigin } from "../hooks/useViewOrigin.ts";
import { embedDocumentRequest, normalizeDocument } from "../lib/api-documents.ts";
import { COLLECTION_TEXT_LIMIT, collectionView } from "../lib/collection-search.ts";
import {
  type CollectionDialog,
  type Creation,
  type DeleteTarget,
  isCreation,
  keptSelection,
  matchesDeleteTarget,
  selectedDocument,
} from "../lib/collection-selection.ts";
import { collectionStatus, UNREACHABLE_NOTICE } from "../lib/collection-status.ts";
import { documentCreateBody } from "../lib/document-create.ts";
import type { DocumentEdit } from "../lib/document-edit.ts";
import type {
  ConnectionStatus,
  DocumentDraft,
  GraphDocument,
  JsonObject,
  Notify,
} from "../types.ts";

/** A request the server refused because the document was missing. */
interface Refusal {
  /** No write that left the document stored was acknowledged since the
   * request began, so the refusal still proves it absent. */
  proves: () => boolean;
  /** A version read while the request was out, if any. */
  latest?: GraphDocument | null;
}

interface PendingRead {
  key: string;
  read: DocumentRequest;
  disputed?: boolean;
  creation?: boolean;
  // A later read can see an edit, a deletion (null), or a recreation.
  latest?: GraphDocument | null;
}

/** Whether rows read from the server show a key last seen deleted. Each such
 * key is then known to be stored again. */
function storedAgain(deleted: Set<string>, rows: readonly GraphDocument[]) {
  return rows.filter((row) => deleted.delete(row._key)).length > 0;
}

interface CollectionsScreenProps {
  api: CogniGraphApi;
  connection: ConnectionStatus;
  notify: Notify;
  /** Check the server again now (the health poll). */
  onCheckConnection: () => void;
}

export function CollectionsScreen({
  api,
  connection,
  notify,
  onCheckConnection,
}: CollectionsScreenProps) {
  // The browsed collection comes from the URL (/collections/{collection});
  // An optional ?doc={key} enters whole-collection search, so off-page
  // documents are resolved by key instead of silently selecting the first row.
  const { dataWrite } = useAccess();
  const { collection = "documents" } = useParams();
  const [searchParams, setSearchParams] = useSearchParams();
  const targetKey = searchParams.get("doc") ?? undefined;
  const [editingId, setEditingId] = useState<string>();
  const [selectedKey, setSelectedKey] = useState<string>();
  // The selected row the operator picked or worked with, unlike the first row
  // of a page, which is selected with it.
  const [chosenKey, setChosenKey] = useState<string>();
  // What the inspector shows, for requests answered after this render.
  const inspected = useRef<{ key?: string; editing: boolean; followed: boolean }>({
    editing: false,
    followed: false,
  });
  // The read-back of the document just created: shown in the inspector even
  // when the current search or page does not contain it. The ref lets the
  // list and search effects keep that selection without reloading on it.
  const [created, setCreated] = useState<GraphDocument>();
  const createdKey = useRef<string | undefined>(undefined);
  createdKey.current = created?._key;
  // The inspector keeps one creation even after a repeat drops its row.
  // Its need for a fresh read outlives that result and any query switch.
  const lostCreation = useRef<string>(undefined);
  // A conflict invalidates the input. If reading the new document fails,
  // the next Generate action must refresh it before another POST is allowed.
  const conflicted = useRef(new Set<string>());
  /** A page or search may observe a newer version while an exact read
   * after creation or an embedding request is in flight. */
  const pendingReads = useRef(new Set<PendingRead>());
  /** Keys last seen deleted or missing. The count was read after that, or is
   * read again when the document is seen stored again. */
  const deletedKeys = useRef(new Set<string>());
  const beginObservation = () => {
    return (
      rows: readonly GraphDocument[],
      missing?: readonly string[],
      lost?: ReadonlySet<string>,
    ) => {
      for (const key of missing ?? []) deletedKeys.current.add(key);
      for (const pending of pendingReads.current) {
        if (!pending.read.onScreen()) continue;
        if (pending.creation && lost?.has(pending.key)) pending.disputed = true;
        const match = rows.find((row) => row._key === pending.key);
        if (match) pending.latest = match;
        else if (missing?.includes(pending.key)) pending.latest = null;
      }
      const key = createdKey.current;
      if (!key) return;
      if (lost?.has(key)) lostCreation.current = key;
      const stored = rows.find((row) => row._key === key);
      if (stored || missing?.includes(key)) lostCreation.current = undefined;
      if (stored) setCreated(stored);
      else if (missing?.includes(key)) {
        createdKey.current = undefined;
        setCreated(undefined);
      }
    };
  };
  const tableRegion = useRef<HTMLElement>(null);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [search, setSearch] = useState(targetKey ?? "");
  const [category, setCategory] = useState("all");
  const [embedding, setEmbedding] = useState("all");
  const [pageSize, setPageSize] = useState(25);
  const [page, setPage] = useState(1);
  // Reset paging when the browsed collection changes (React's render-time
  // derived-state reset — the component instance survives route changes).
  const [pagedCollection, setPagedCollection] = useState(collection);
  const [dialog, setDialog] = useState<CollectionDialog | null>(null);
  const serverQuery = search.trim();
  // While the last health check found the server unreachable, no list or
  // search request is sent; the screen says so instead of showing an empty
  // result.
  const connected = connection !== "offline";
  const searchState = useCollectionSearch(
    api,
    collection,
    serverQuery,
    connection,
    () => (inspected.current.editing ? inspected.current.key : undefined),
    beginObservation,
    (key) => refreshChanged(key),
  );
  // A write that completes after the route moved to another collection keeps
  // its server effect but leaves the new view alone. If the screen came back
  // to the collection by then, it reads its rows and count again.
  const beginRequest = useViewOrigin(collection, api);
  const elsewhere = ` in ${collection}`;
  // A new search result selects its first hit unless the selection is among
  // the hits, is the document just created or is held back until a read
  // confirms it.
  const hits = searchState.result?.documents;
  const heldHits = searchState.unsettled;
  useEffect(() => {
    if (!hits) return;
    setSelectedKey((current) => keptSelection(current, hits, createdKey.current, heldHits));
  }, [hits, heldHits]);
  const browsed = useCollectionPage(api, collection, {
    page,
    pageSize,
    connected,
    searching: Boolean(serverQuery),
    followedKey: () => (inspected.current.followed ? inspected.current.key : undefined),
    confirmMoved: (key) => refreshChanged(key),
    createdKey: created?._key,
    onPage: setPage,
    beginObservation,
    onLoaded: (rows, offPage, unsettled) => {
      const retained = offPage?._key ?? createdKey.current;
      setSelectedKey((current) => keptSelection(current, rows, retained, unsettled));
      if (storedAgain(deletedKeys.current, offPage ? [...rows, offPage] : rows))
        browsed.readCount();
    },
  });
  // The catalog can arrive before or after a search. A fresh search may
  // reveal the same excess as an earlier one, even with different keys.
  // Within one search, retry only on additional hits or a known recreation.
  const { observation, searching, rechecked, recheck } = searchState;
  const { total, countSettled, countedSearch, observedSearch, readCount } = browsed;
  const excess = hits && total !== undefined && hits.length > total;

  // A failed count cannot settle a mismatch that a successful recount
  // already established. Keep that evidence across same-query retries,
  // separately from the one automatic repeat allowed per observation.
  const [disputedCount, setDisputedCount] = useState<number>();
  useEffect(() => {
    if (!hits || !observation) {
      setDisputedCount(undefined);
    } else if (connected) {
      // Early rows can be counted before an outstanding confirmation
      // finishes. Its own recount may then fail.
      if (total !== undefined && observedSearch === observation) {
        setDisputedCount(hits.length > total ? total : undefined);
      } else if (!searching && disputedCount !== undefined && hits.length <= disputedCount) {
        setDisputedCount(undefined);
      }
    }
  }, [hits, observation, connected, searching, total, observedSearch, disputedCount]);

  const countAsked = useRef<{ observation: symbol; hits: number }>(undefined);
  useEffect(() => {
    if (!connected || !hits || !observation) return;
    const asked = countAsked.current;
    // After a catalog failure, allow one retry per search. The text hits
    // can arrive after the initial exact hit but before its recount.
    const fresh = asked?.observation !== observation;
    const recount =
      total === undefined
        ? countSettled && fresh && hits.length > 0
        : excess && (fresh || hits.length > asked.hits);
    if (storedAgain(deletedKeys.current, hits) || recount) {
      countAsked.current = { observation, hits: hits.length };
      readCount(observation);
    } else if (excess && countedSearch === observation && !searching && !rechecked) {
      // The exact and text reads can straddle a deletion. A successful
      // recount still below the combined result cannot tell which row
      // disappeared. Repeat both reads once, preserving any open draft.
      recheck(observation);
    }
  }, [
    hits,
    observation,
    total,
    countSettled,
    countedSearch,
    readCount,
    connected,
    searching,
    rechecked,
    recheck,
    excess,
  ]);

  if (pagedCollection !== collection) {
    conflicted.current.clear();
    lostCreation.current = undefined;
    deletedKeys.current.clear();
    countAsked.current = undefined;
    setPagedCollection(collection);
    setPage(1);
    setSearch(targetKey ?? "");
    setCategory("all");
    setEmbedding("all");
    setSelectedKey(undefined);
    setChosenKey(undefined);
    setCreated(undefined);
    setInspectorOpen(true);
    setDialog(null);
  }

  useEffect(() => {
    if (!targetKey) return;
    setSearch(targetKey);
    setPage(1);
    setInspectorOpen(true);
    setSearchParams(
      (current) => {
        const next = new URLSearchParams(current);
        next.delete("doc");
        return next;
      },
      { replace: true },
    );
  }, [targetKey, setSearchParams]);

  const activeDocs = serverQuery ? (searchState.result?.documents ?? []) : browsed.documents;
  const view = collectionView(
    activeDocs,
    { category, embedding },
    {
      page,
      pageSize,
      search: Boolean(serverQuery),
      total: browsed.total,
      hasNext: browsed.hasNext,
    },
  );
  const busy = serverQuery ? searchState.searching : browsed.loading;
  const failures = serverQuery
    ? (searchState.result?.errors ?? [])
    : browsed.error
      ? [browsed.error]
      : [];
  const errors = [...failures];
  if (
    connected &&
    !searching &&
    countedSearch === observation &&
    ((rechecked && excess) ||
      (total === undefined && disputedCount !== undefined && hits && hits.length > disputedCount))
  ) {
    errors.unshift(
      total === undefined
        ? "Some rows may be out of date. The new count could not be verified."
        : "Some rows may be out of date. The results exceed the collection count.",
    );
  }
  if (searchState.unverifiedEditor) {
    errors.unshift(`The current version of ${searchState.unverifiedEditor} is unconfirmed.`);
  }
  const status = collectionStatus({
    unreachable: !connected,
    busy,
    failed: errors.length > 0,
    pageUnavailable: !serverQuery && Boolean(browsed.error),
    summary: view.summary,
  });
  // A background read can change filter membership while the editor is
  // open. Keep the same inspector mounted without adding a hidden table row.
  const edited = editingId
    ? activeDocs.find((doc) => doc._id === editingId && doc._key === selectedKey)
    : undefined;
  // A repeated search can move the edited hit to another page.
  const hiddenEdit = edited && !view.visible.includes(edited) ? edited : undefined;
  const selected = selectedDocument(
    view.visible,
    selectedKey,
    hiddenEdit ??
      (!serverQuery && browsed.offPage?._key === selectedKey ? browsed.offPage : created),
  );
  const shownKey = inspectorOpen ? selected?._key : undefined;
  const editing = shownKey !== undefined && editingId === selected?._id;
  inspected.current = {
    key: shownKey,
    editing,
    followed: editing || shownKey === chosenKey || shownKey === created?._key,
  };
  // Explicit navigation releases an off-page editor. An editor that
  // remains mounted must still be tracked on the next background read.
  const leaveHiddenEditor = (
    destination: number,
    size: number,
    filters = { category, embedding },
  ) => {
    if (!edited || edited._key === createdKey.current) return;
    const next = collectionView(activeDocs, filters, {
      page: destination,
      pageSize: size,
      search: Boolean(serverQuery),
    });
    if (!next.visible.includes(edited)) setEditingId(undefined);
  };
  const changePageSize = (size: number) => {
    leaveHiddenEditor(1, size);
    setChosenKey(undefined);
    setPageSize(size);
    setPage(1);
  };
  // A late list refresh or create read can change the selection under a
  // modal. Discard the confirmation even if the old key later reappears.
  const creation = isCreation(dialog) ? dialog : null;
  const deletion = isCreation(dialog) ? null : dialog;
  const currentDialog = useRef(dialog);
  useLayoutEffect(() => {
    currentDialog.current = dialog;
  }, [dialog]);
  if (
    deletion &&
    (!dataWrite || !inspectorOpen || !matchesDeleteTarget(deletion, collection, selected))
  ) {
    setDialog(null);
  }
  const filterChanged = (field: "category" | "embedding") => (value: string) => {
    const filters = { category, embedding, search: "", [field]: value };
    leaveHiddenEditor(1, pageSize, filters);
    if (field === "category") setCategory(value);
    else setEmbedding(value);
    if (serverQuery) setPage(1);
  };

  /** Shows an acknowledged write: the stored document, or null once deleted.
   * A `stale` read began under a search since replaced: it is shown, and a
   * hit that search lost stays held, so Generate reads it first. */
  const applyWrite = (
    key: string,
    document: GraphDocument | null,
    readBack = false,
    readObservation?: symbol,
    stale = false,
  ) => {
    for (const pending of pendingReads.current) {
      if (pending.key === key && pending.read.onScreen()) pending.latest = document;
    }
    conflicted.current.delete(key);
    if (document) deletedKeys.current.delete(key);
    else deletedKeys.current.add(key);
    const confirm = readBack ? refreshChanged : undefined;
    browsed.applyWrite(key, document, confirm);
    const verified = searchState.applyWrite(key, document, confirm, readObservation, stale);
    if (verified && lostCreation.current === key) lostCreation.current = undefined;
    setCreated((shown) => (shown?._key === key ? (document ?? undefined) : shown));
  };

  const documentPath = (key: string, name = collection) =>
    `/documents/${encodeURIComponent(name)}/${encodeURIComponent(key)}`;

  /** A disagreeing search can read before or after an exact GET, even during
   * a recheck. Read again after both replies. Bound automatic work under
   * constant churn and require a fresh read before another embedding. */
  const showStored = async (
    key: string,
    context: {
      creation?: boolean;
      confirmation?: boolean;
      original?: GraphDocument;
      refusal?: Refusal;
      fallback?: "keep" | "missing";
    } = {},
    remaining = 2,
  ): Promise<GraphDocument | "missing" | undefined> => {
    const { creation, original, refusal, fallback } = context;
    const read = beginRequest(key);
    // Until a read of the document succeeds, the version on screen is
    // unconfirmed: Generate reads it again instead of embedding its text.
    // Applying a read or a write receipt lifts this.
    conflicted.current.add(key);
    const readObservation = searchState.readObservation();
    const pending: PendingRead = { key, read, creation };
    pendingReads.current.add(pending);
    let stored: GraphDocument | null | undefined;
    try {
      stored = normalizeDocument(await api.getExact<JsonObject>(documentPath(key)), collection);
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) stored = null;
      else if (
        !refusal &&
        // A confirmed absence already gets a deletion notice from createDocument.
        (creation
          ? pending.latest !== null && (pending.latest !== undefined || fallback !== "missing")
          : pending.latest === undefined && fallback === undefined)
      ) {
        notify(
          `Document ${key} was ${creation ? "created" : "changed"}, but could not be loaded. Refresh the collection: ${error instanceof Error ? error.message : "read failed"}`,
          "warning",
        );
      }
    } finally {
      pendingReads.current.delete(pending);
    }
    if (!read.onScreen()) return;
    const recheck = (next: typeof context) => {
      if (remaining > 0) return showStored(key, next, remaining - 1);
      conflicted.current.add(key);
      notify(
        `Document ${key} keeps changing. Refresh the collection before continuing.`,
        "warning",
      );
    };
    // A canceled search cannot close a draft or authorize Generate.
    // Keep write receipts and their read-backs independent of the search.
    if (readObservation.cancelled()) {
      if (context.confirmation) {
        if (stored) searchState.preview(key, stored);
        return;
      }
      // A receipt still stands, but its subsequent GET can predate a
      // replacement. Verify before unmounting a surviving editor.
      if (inspected.current.editing && inspected.current.key === key)
        return recheck({ original, creation, fallback: pending.latest ? "keep" : undefined });
    }
    if (read.overtaken())
      return creation ? undefined : recheck({ confirmation: context.confirmation });
    if (pending.disputed) return recheck(context);

    // A failed refresh proves nothing. An earlier refusal already proved
    // absence unless a write has left the document stored since.
    let seen = pending.latest;
    if (stored === undefined && refusal?.proves()) {
      stored = null;
      if (seen === undefined) seen = refusal.latest;
    }
    if (stored === undefined && (seen || fallback)) {
      conflicted.current.add(key);
      if (
        !creation &&
        (seen ||
          fallback === "keep" ||
          (inspected.current.editing && inspected.current.key === key))
      ) {
        notify(
          `Could not confirm the current version of ${key}. Refresh before generating its embedding.`,
          "warning",
        );
      }
    }
    if (seen !== undefined && stored === undefined) {
      return seen === null ? "missing" : undefined;
    }
    if (
      seen !== undefined &&
      stored !== undefined &&
      JSON.stringify(seen?.raw) !== JSON.stringify(stored?.raw)
    ) {
      // Only a fallback if the recheck fails. A copy identical to the one
      // the request carried was read before the deletion. Anything else,
      // even with the same creation time, may be a replacement.
      const reread =
        stored === null &&
        original &&
        seen &&
        JSON.stringify(seen.raw) === JSON.stringify(original.raw);
      conflicted.current.add(key);
      return recheck({
        original,
        creation,
        confirmation: context.confirmation,
        fallback: reread || seen === null ? "missing" : "keep",
      });
    }
    if (stored === undefined) {
      if (fallback !== "missing") return;
      // A replacement may carry a caller-supplied creation stamp. A failed
      // recheck cannot justify discarding an active draft on that evidence.
      if (inspected.current.editing && inspected.current.key === key) return;
      stored = null;
    }
    applyWrite(key, stored, true, readObservation.answered, readObservation.cancelled());
    return stored ?? "missing";
  };

  const refreshChanged = async (key: string) => {
    const current = beginRequest(key);
    conflicted.current.add(key);
    // An older read cannot clear the retry gate if confirmation fails.
    for (const pending of pendingReads.current) {
      if (pending.key === key && pending.read.onScreen()) pending.disputed = true;
    }
    const result = await showStored(key, { confirmation: true });
    if (!current.onScreen()) return;
    if (result === "missing") browsed.refresh();
    // A late positive answer can supersede an earlier confirmed deletion.
    // Ask the catalog again, even if its old reply is still in flight.
    else if (result) browsed.recount();
  };

  /** Shows what a write's answer says it left, unless another write of the
   * document was acknowledged meanwhile: then only the server knows which
   * version is stored. */
  const showWritten = async (
    write: DocumentRequest,
    key: string,
    document: GraphDocument | null,
  ) => {
    const overtaken = write.overtaken();
    write.acknowledge(document ? "stored" : "missing");
    if (overtaken) await showStored(key);
    else applyWrite(key, document);
  };

  /** A conflict says the document is stored in a version not read yet. A
   * page or search still out may answer with an older one, or miss the key:
   * it confirms the key first. Then the document is read now. */
  const refreshConflicted = (key: string) => {
    browsed.dispute(key, refreshChanged);
    searchState.dispute(key, refreshChanged);
    return refreshChanged(key);
  };

  const refreshMissing = async (original: GraphDocument, refusal: Refusal) => {
    const current = beginRequest(original._key);
    conflicted.current.add(original._key);
    await showStored(original._key, { original, refusal });
    if (current.onScreen()) browsed.refresh();
  };

  // The rows and the count of this visit were read before or after the write
  // was stored, and the document may have been saved again since.
  useLateWrites(api, (written, key, outcome) => {
    if (written !== collection) return;
    const late = beginRequest(key);
    // A late deletion or refusal agrees with a refusal still out here.
    late.acknowledge(typeof outcome === "object" || outcome === "deleted" ? "missing" : "stored");
    if (typeof outcome === "object") {
      // The new visit can already have seen a replacement. Preserve that
      // observation when applying the same refusal rule as the first visit.
      const latest =
        activeDocs.find((doc) => doc._key === key) ??
        (selected?._key === key ? selected : undefined);
      void refreshMissing(outcome.missing, { proves: () => !late.rewritten(), latest });
      return;
    }
    if (outcome === "conflict") {
      void refreshConflicted(key);
      return;
    }
    browsed.refresh();
    void showStored(key);
  });

  const createDocument = async (draft: DocumentDraft, opened: Creation) => {
    const { onScreen } = beginRequest();
    try {
      const created = await api.post<JsonObject>(
        "/documents",
        documentCreateBody(collection, draft),
      );
      if (!onScreen()) {
        reportLateWrite(api, collection, String(created._key));
        notify(`Document created through the API${elsewhere}`);
        return;
      }
      // POST returns an identity receipt, not the stored JSON. Read it back
      // before exposing the inspector; request metadata is not document data.
      browsed.recount();
      // The new document takes the selection only from a screen that has not
      // been used since: not from an open editor or another dialog.
      const announce = () => {
        browsed.refresh();
        notify("Document created through the API");
      };
      if (currentDialog.current !== opened) return announce();
      setDialog(null);
      const key = String(created._key);
      const read = beginRequest(key);
      const document = await showStored(key, { creation: true });
      if (!onScreen()) {
        notify(`Document created through the API${elsewhere}`);
        return;
      }
      // A lookup can expose the key for an edit or delete before this reply.
      if (read.overtaken()) return;
      if (!document || document === "missing") {
        browsed.refresh();
        if (document === "missing")
          notify(`Document ${key} was deleted after creation.`, "warning");
        return;
      }
      const dialogNow = currentDialog.current;
      if (inspected.current.editing || (dialogNow && dialogNow !== opened)) return announce();
      // Shown from its read-back; the page is read again rather than having
      // the document spliced in, so it keeps `pageSize` rows in server order.
      createdKey.current = document._key;
      setCreated(document);
      setSelectedKey(document._key);
      setInspectorOpen(true);
      browsed.reload();
      notify("Document created through the API");
    } catch (error) {
      notify(error instanceof Error ? error.message : "Document creation failed", "error");
    }
  };

  const updateDocument = async (updated: DocumentEdit) => {
    if (Object.keys(updated.patch).length === 0) return;
    const write = beginRequest(updated.key);
    const saved = await api.patchExact<JsonObject>(documentPath(updated.key), updated.patch);
    if (!write.onScreen()) {
      reportLateWrite(api, collection, updated.key);
      notify(`Document saved through the API${elsewhere}`);
      return;
    }
    await showWritten(write, updated.key, normalizeDocument(saved, collection));
    notify("Document saved through the API");
  };

  const embedDocument = async () => {
    if (!selected) return;
    setChosenKey(selected._key);
    if (
      conflicted.current.has(selected._key) ||
      lostCreation.current === selected._key ||
      searchState.unverifiedEditor === selected._key ||
      heldHits?.has(selected._key)
    ) {
      notify("Refreshing the document. Review it before generating its embedding.", "warning");
      await refreshChanged(selected._key);
      return;
    }
    const write = beginRequest(selected._key);
    // A replacement may already be visible when a late refusal arrives.
    // Only fall back to that refusal if the refresh fails and nothing newer was seen.
    const post: PendingRead = { key: selected._key, read: write };
    pendingReads.current.add(post);
    let response: { model?: string };
    try {
      response = await api.post<{ model?: string }>(
        "/documents/embed",
        embedDocumentRequest(collection, selected),
      );
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) {
        notify(
          `Document ${selected._key} was deleted meanwhile. No embedding was stored.`,
          "warning",
        );
        if (!write.onScreen()) {
          reportLateWrite(api, collection, selected._key, { missing: selected });
          return;
        }
        // Snapshot what was read before the refusal, then invalidate
        // outstanding writes. A refusal of another request agrees with this
        // one; a save acknowledged since either began outranks both.
        const refusal = { proves: () => !write.rewritten(), latest: post.latest };
        write.acknowledge("missing");
        await refreshMissing(selected, refusal);
        return;
      }
      notify(error instanceof Error ? error.message : "Embedding failed", "error");
      if (error instanceof ApiError && error.status === 409) {
        if (!write.onScreen()) {
          reportLateWrite(api, collection, selected._key, "conflict");
          return;
        }
        // A PATCH may have committed earlier but still be waiting for its
        // response. Force it to read back instead of restoring stale text.
        write.acknowledge();
        await refreshConflicted(selected._key);
      }
      return;
    } finally {
      pendingReads.current.delete(post);
    }
    const embedded = `Embedded through ${response.model ?? "the configured provider"}`;
    if (!write.onScreen()) {
      reportLateWrite(api, collection, selected._key);
      notify(`${embedded}${elsewhere}`);
      return;
    }
    // Acknowledge the POST independently of its subsequent read.
    write.acknowledge();
    const outcome = await showStored(selected._key, { original: selected });
    if (!write.onScreen()) notify(`${embedded}${elsewhere}`);
    else if (outcome === "missing") {
      browsed.refresh();
      notify(`${embedded}. Document ${selected._key} was deleted afterward.`, "warning");
    } else notify(embedded);
  };

  const deleteDocument = async (target: DeleteTarget) => {
    if (target !== deletion || !matchesDeleteTarget(target, collection, selected)) return;
    const write = beginRequest(target.key);
    try {
      await api.delete(documentPath(target.key, target.collection));
      if (!write.onScreen()) {
        reportLateWrite(api, target.collection, target.key, "deleted");
        notify(`Document deleted through the API${elsewhere}`);
        return;
      }
      // Offsets after the deleted row shift: read the page again, so the row
      // that moves up from the next page is shown, and the count again, which
      // also stays right when the deletion found nothing to remove.
      browsed.refresh();
      // A dismissed confirmation can be followed by another selection or draft.
      if (currentDialog.current === target) {
        setSelectedKey(undefined);
        setInspectorOpen(false);
        setDialog(null);
      }
      await showWritten(write, target.key, null);
      notify("Document deleted through the API");
    } catch (error) {
      notify(error instanceof Error ? error.message : "Document deletion failed", "error");
    }
  };

  return (
    <main className={inspectorOpen && selected ? "workspace with-inspector" : "workspace"}>
      <section className="collection-panel">
        <CollectionToolbar
          categories={view.categories}
          category={category}
          collection={collection}
          documentCount={browsed.total}
          embedding={embedding}
          onCategory={filterChanged("category")}
          onCreate={() => setDialog({ creating: true })}
          onEmbedding={filterChanged("embedding")}
          onReset={() => {
            setPage(1);
            setSearch("");
            setCategory("all");
            setEmbedding("all");
          }}
          onSearch={(value) => {
            setPage(1);
            setSearch(value);
          }}
          search={search}
        />
        <div className="collection-scope" aria-live="polite">
          {serverQuery ? (
            <>
              <p>
                Search retrieves up to {COLLECTION_TEXT_LIMIT} text matches plus an exact key.
                Category choices and filters apply only to retrieved documents.
              </p>
              {searchState.result?.textLimitReached ? (
                <p>
                  <strong>Text limit reached; more matches may exist.</strong> Refine the search to
                  narrow the results.
                </p>
              ) : null}
            </>
          ) : (
            <p>
              Category choices and filters apply only to the loaded collection page. Page controls
              browse the full collection.
            </p>
          )}
          {!connected ? <ErrorAlert title={UNREACHABLE_NOTICE} /> : null}
          {!connected ? (
            <Button onClick={onCheckConnection} size="small">
              Check connection
            </Button>
          ) : null}
          {connected && errors.length ? (
            <ErrorAlert title={`Results may be incomplete. ${errors.join(" ")}`} />
          ) : null}
          {connected && errors.length ? (
            <Button onClick={serverQuery ? searchState.retry : browsed.refresh} size="small">
              {serverQuery ? "Retry search" : "Retry collection"}
            </Button>
          ) : null}
        </div>
        {busy ? <Spin className="panel-loading" size="small" /> : null}
        <DocumentTable
          documents={view.visible}
          onPage={(destination) => {
            if (destination !== page) {
              leaveHiddenEditor(destination, pageSize);
              setChosenKey(undefined);
            }
            setPage(destination);
          }}
          onPageSize={changePageSize}
          onSelect={selectDocument}
          page={view.page}
          pageSize={pageSize}
          selectedKey={selected?._key}
          summary={status.summary}
          hasNextPage={view.hasNext}
          busy={busy}
          emptyDescription={status.empty}
          regionRef={tableRegion}
        />
      </section>
      {inspectorOpen && selected ? (
        <DocumentInspector
          key={selected._id}
          document={selected}
          fallbackFocus={tableRegion}
          onEditing={setEditingId}
          onClose={() => setInspectorOpen(false)}
          onDelete={() => {
            setChosenKey(selected._key);
            setDialog({ collection, key: selected._key, title: selected.title });
          }}
          onEmbed={embedDocument}
          onUpdate={updateDocument}
        />
      ) : null}
      {creation && dataWrite ? (
        <DocumentDialog
          collection={collection}
          fallbackFocus={tableRegion}
          mode="create"
          onCancel={() => setDialog(null)}
          onCreate={(draft) => createDocument(draft, creation)}
        />
      ) : null}
      {deletion ? (
        <DocumentDialog
          fallbackFocus={tableRegion}
          mode="delete"
          onCancel={() => setDialog(null)}
          onDelete={deleteDocument}
          target={deletion}
        />
      ) : null}
    </main>
  );

  function selectDocument(document: GraphDocument) {
    setSelectedKey(document._key);
    setChosenKey(document._key);
    setInspectorOpen(true);
  }
}
