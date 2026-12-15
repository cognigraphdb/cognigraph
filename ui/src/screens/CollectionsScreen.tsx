import { Button, Spin } from "antd";
import { useEffect, useRef, useState } from "react";
import { useParams, useSearchParams } from "react-router";
import { ApiError, type CogniGraphApi } from "../api/client.ts";
import { useAccess } from "../components/AccessBoundary.tsx";
import { CollectionToolbar } from "../components/CollectionToolbar.tsx";
import { DocumentDialog } from "../components/DocumentDialog.tsx";
import { DocumentInspector } from "../components/DocumentInspector.tsx";
import { DocumentTable } from "../components/DocumentTable.tsx";
import { ErrorAlert } from "../components/ErrorAlert.tsx";
import { useCollectionSearch } from "../hooks/useCollectionSearch.ts";
import { type DocumentRequest, useViewOrigin } from "../hooks/useViewOrigin.ts";
import { withWrites } from "../lib/acknowledged-writes.ts";
import { embedDocumentRequest, normalizeDocument } from "../lib/api-documents.ts";
import { pageAfterRead } from "../lib/collection-paging.ts";
import { COLLECTION_TEXT_LIMIT, collectionView } from "../lib/collection-search.ts";
import { keptSelection, selectedDocument } from "../lib/collection-selection.ts";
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
  const [documents, setDocuments] = useState<GraphDocument[]>([]);
  // The collection's true size comes from the catalog — the page shows at
  // most `pageSize` documents, and the heading must not conflate the two.
  const [totalCount, setTotalCount] = useState<number>();
  const [selectedKey, setSelectedKey] = useState<string>();
  // The read-back of the document just created: shown in the inspector even
  // when the current search or page does not contain it. The ref lets the
  // list and search effects keep that selection without reloading on it.
  const [created, setCreated] = useState<GraphDocument>();
  const createdKey = useRef<string | undefined>(undefined);
  createdKey.current = created?._key;
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [search, setSearch] = useState(targetKey ?? "");
  const [category, setCategory] = useState("all");
  const [embedding, setEmbedding] = useState("all");
  const [pageSize, setPageSize] = useState(25);
  const [page, setPage] = useState(1);
  // Reset paging when the browsed collection changes (React's render-time
  // derived-state reset — the component instance survives route changes).
  const [pagedCollection, setPagedCollection] = useState(collection);
  const changePageSize = (size: number) => {
    setPageSize(size);
    setPage(1);
  };
  const [dialog, setDialog] = useState<"create" | "delete" | null>(null);
  const [loading, setLoading] = useState(false);
  const serverQuery = search.trim();
  // While the last health check found the server unreachable, no list or
  // search request is sent; the screen says so instead of showing an empty
  // result.
  const connected = connection !== "offline";
  const searchState = useCollectionSearch(api, collection, serverQuery, connection);
  // A write that completes after the route moved to another collection keeps
  // its server effect but leaves the new view alone.
  const beginRequest = useViewOrigin(collection, api);
  const elsewhere = ` in ${collection}`;
  // A new search result selects its first hit unless the selection is among
  // the hits or is the document just created.
  const hits = searchState.result?.documents;
  useEffect(() => {
    if (hits) setSelectedKey((current) => keptSelection(current, hits, createdKey.current));
  }, [hits]);
  const [loadedPage, setLoadedPage] = useState("");
  const [listError, setListError] = useState("");
  const [listRevision, setListRevision] = useState(0);
  const listOwner = JSON.stringify([collection, page, pageSize, listRevision]);
  // Bumped to read the collection count again (after a deletion).
  const [countRevision, setCountRevision] = useState(0);

  if (pagedCollection !== collection) {
    setPagedCollection(collection);
    setPage(1);
    setSearch(targetKey ?? "");
    setCategory("all");
    setEmbedding("all");
    setDocuments([]);
    setTotalCount(undefined);
    setSelectedKey(undefined);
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

  useEffect(() => {
    if (!connected || serverQuery) {
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    setListError("");
    setLoadedPage("");
    api
      .getExact<{ results: JsonObject[] }>(
        `/documents?collection=${encodeURIComponent(collection)}&limit=${pageSize}&offset=${
          (page - 1) * pageSize
        }`,
      )
      .then(({ results }) => {
        if (!active) return;
        const shown = pageAfterRead(page, results.length);
        if (shown !== page) {
          setPage(shown);
          return;
        }
        const next = results.map((item) => normalizeDocument(item, collection));
        setDocuments(next);
        setLoadedPage(listOwner);
        setSelectedKey((current) => keptSelection(current, next, createdKey.current));
      })
      .catch((error: Error) => {
        if (active) setListError(`Documents: ${error.message}`);
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [api, collection, connected, page, pageSize, serverQuery, listOwner]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new countRevision reads the count again.
  useEffect(() => {
    if (!connected) return;
    let active = true;
    api
      .get<{ collections: Array<{ name: string; count: number }> }>("/collections")
      .then(({ collections }) => {
        if (!active) return;
        setTotalCount(collections.find((info) => info.name === collection)?.count);
      })
      .catch(() => {
        if (active) setTotalCount(undefined);
      });
    return () => {
      active = false;
    };
  }, [api, collection, connected, countRevision]);

  const activeDocs = serverQuery
    ? (searchState.result?.documents ?? [])
    : loadedPage === listOwner
      ? documents
      : [];
  const view = collectionView(
    activeDocs,
    { category, embedding },
    {
      page,
      pageSize,
      search: Boolean(serverQuery),
      total: totalCount,
    },
  );
  const busy = serverQuery ? searchState.searching : loading;
  const errors = serverQuery ? (searchState.result?.errors ?? []) : listError ? [listError] : [];
  const status = collectionStatus({
    unreachable: !connected,
    busy,
    failed: errors.length > 0,
    pageUnavailable: !serverQuery && Boolean(listError),
    summary: view.summary,
  });
  const selected = selectedDocument(view.visible, selectedKey, created);
  const filterChanged = (set: (value: string) => void) => (value: string) => {
    set(value);
    if (serverQuery) setPage(1);
  };

  /** Shows an acknowledged write: the stored document, or null once deleted. */
  const applyWrite = (key: string, document: GraphDocument | null) => {
    setDocuments((rows) => withWrites(rows, new Map([[key, document]])));
    searchState.applyWrite(key, document);
    setCreated((shown) => (shown?._key === key ? (document ?? undefined) : shown));
  };

  const documentPath = (key: string) =>
    `/documents/${encodeURIComponent(collection)}/${encodeURIComponent(key)}`;

  /** Reads a document back and shows it as it is stored now, or drops it when
   * it is gone; again if another write was acknowledged during the read. */
  const showStored = async (key: string): Promise<void> => {
    const read = beginRequest(key);
    let stored: GraphDocument | null;
    try {
      stored = normalizeDocument(await api.getExact<JsonObject>(documentPath(key)), collection);
    } catch (error) {
      if (!(error instanceof ApiError && error.status === 404)) {
        notify(
          `Document ${key} was changed, but could not be loaded. Refresh the collection: ${error instanceof Error ? error.message : "read failed"}`,
          "warning",
        );
        return;
      }
      stored = null;
    }
    if (!read.onScreen()) return;
    if (read.overtaken()) return showStored(key);
    applyWrite(key, stored);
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
    write.acknowledge();
    if (overtaken) await showStored(key);
    else applyWrite(key, document);
  };

  const createDocument = async (draft: DocumentDraft) => {
    const { onScreen } = beginRequest();
    try {
      const created = await api.post<JsonObject>(
        "/documents",
        documentCreateBody(collection, draft),
      );
      if (!onScreen()) {
        notify(`Document created through the API${elsewhere}`);
        return;
      }
      // POST returns an identity receipt, not the stored JSON. Read it back
      // before exposing the inspector; request metadata is not document data.
      setTotalCount((current) => (current === undefined ? undefined : current + 1));
      setDialog(null);
      const key = String(created._key);
      let stored: JsonObject;
      try {
        stored = await api.getExact<JsonObject>(documentPath(key));
      } catch (error) {
        notify(
          `Document ${key} was created, but could not be loaded. Refresh the collection: ${error instanceof Error ? error.message : "read failed"}`,
          "warning",
        );
        return;
      }
      if (!onScreen()) {
        notify(`Document created through the API${elsewhere}`);
        return;
      }
      const document = normalizeDocument(stored, collection);
      // Shown from its read-back; the page is read again rather than having
      // the document spliced in, so it keeps `pageSize` rows in server order.
      createdKey.current = document._key;
      setCreated(document);
      setSelectedKey(document._key);
      setInspectorOpen(true);
      setListRevision((current) => current + 1);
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
      notify(`Document saved through the API${elsewhere}`);
      return;
    }
    await showWritten(write, updated.key, normalizeDocument(saved, collection));
    notify("Document saved through the API");
  };

  const embedDocument = async () => {
    if (!selected) return;
    const write = beginRequest(selected._key);
    try {
      const response = await api.post<{ model?: string }>(
        "/documents/embed",
        embedDocumentRequest(collection, selected),
      );
      const embedded = `Embedded through ${response.model ?? "the configured provider"}`;
      if (!write.onScreen()) {
        notify(`${embedded}${elsewhere}`);
        return;
      }
      // The server stored the vector; show the document as it now is.
      const saved = await api.getExact<JsonObject>(documentPath(selected._key));
      if (!write.onScreen()) {
        notify(`${embedded}${elsewhere}`);
        return;
      }
      await showWritten(write, selected._key, normalizeDocument(saved, collection));
      notify(embedded);
    } catch (error) {
      notify(error instanceof Error ? error.message : "Embedding failed", "error");
    }
  };

  const deleteDocument = async () => {
    if (!selected) return;
    const write = beginRequest(selected._key);
    try {
      await api.delete(documentPath(selected._key));
      if (!write.onScreen()) {
        notify(`Document deleted through the API${elsewhere}`);
        return;
      }
      // Offsets after the deleted row shift: read the page again, so the row
      // that moves up from the next page is shown, and the count again, which
      // also stays right when the deletion found nothing to remove.
      setListRevision((current) => current + 1);
      setCountRevision((current) => current + 1);
      setSelectedKey(undefined);
      setInspectorOpen(false);
      setDialog(null);
      await showWritten(write, selected._key, null);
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
          documentCount={totalCount}
          embedding={embedding}
          onCategory={filterChanged(setCategory)}
          onCreate={() => setDialog("create")}
          onEmbedding={filterChanged(setEmbedding)}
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
            <Button
              onClick={
                serverQuery ? searchState.retry : () => setListRevision((current) => current + 1)
              }
              size="small"
            >
              {serverQuery ? "Retry search" : "Retry collection"}
            </Button>
          ) : null}
        </div>
        {busy ? <Spin className="panel-loading" size="small" /> : null}
        <DocumentTable
          documents={view.visible}
          onPage={setPage}
          onPageSize={changePageSize}
          onSelect={selectDocument}
          page={view.page}
          pageSize={pageSize}
          selectedKey={selected?._key}
          summary={status.summary}
          hasNextPage={view.hasNext}
          busy={busy}
          emptyDescription={status.empty}
        />
      </section>
      {inspectorOpen && selected ? (
        <DocumentInspector
          key={selected._id}
          document={selected}
          onClose={() => setInspectorOpen(false)}
          onDelete={() => setDialog("delete")}
          onEmbed={embedDocument}
          onUpdate={updateDocument}
        />
      ) : null}
      {dialog === "create" && dataWrite ? (
        <DocumentDialog
          collection={collection}
          mode="create"
          onCancel={() => setDialog(null)}
          onCreate={createDocument}
        />
      ) : null}
      {dialog === "delete" && selected && dataWrite ? (
        <DocumentDialog
          collection={collection}
          mode="delete"
          onCancel={() => setDialog(null)}
          onDelete={deleteDocument}
          title={selected.title}
        />
      ) : null}
    </main>
  );

  function selectDocument(document: GraphDocument) {
    setSelectedKey(document._key);
    setInspectorOpen(true);
  }
}
