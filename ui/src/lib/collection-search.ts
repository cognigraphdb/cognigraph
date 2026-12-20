import { ApiError, type CogniGraphApi } from "../api/client.ts";
import type { GraphDocument, JsonObject } from "../types.ts";
import { normalizeDocument } from "./api-documents.ts";
import { type DocumentFilters, filterDocuments } from "./documents.ts";

export const COLLECTION_TEXT_LIMIT = 100;

export interface CollectionSearchResult {
  documents: GraphDocument[];
  textLimitReached: boolean;
  errors: string[];
  // Keep membership separate from the displayed copies updated by writes.
  exactKey?: string;
  textKeys?: string[];
  exactFailed?: boolean;
  textFailed?: boolean;
  missingKeys?: string[];
  /** Exact and text reads observed different states of this key. */
  disputedKey?: string;
  /** Only the exact-key document so far: the text search is still running. */
  pending?: boolean;
}

// The API has a limit, but no offset/cursor or total-match count. An exact key
// can add one document outside that bounded text result set.
//
// The key read answers at once; the text search can take seconds, since its
// first use on a collection builds the collection's text index. When the key
// names a document and the text search is still running, `onExact` receives
// that document alone, marked `pending`, so a link to a document opens it
// without waiting for the index.
export async function loadCollectionSearch(
  api: CogniGraphApi,
  collection: string,
  query: string,
  onExact?: (result: CollectionSearchResult) => void,
): Promise<CollectionSearchResult> {
  const keyRequest = api
    .getExact<JsonObject>(
      `/documents/${encodeURIComponent(collection)}/${encodeURIComponent(query)}`,
    )
    .then(
      (document) => normalizeDocument(document, collection),
      (error: unknown) => {
        if (error instanceof ApiError && error.status === 404) return null;
        throw error;
      },
    );
  const textRequest = api.postExact<{ results: Array<{ document: JsonObject }> }>("/search/text", {
    collection,
    query,
    fields: ["title", "content", "summary", "text"],
    limit: COLLECTION_TEXT_LIMIT,
  });
  let textSettled = false;
  const settleText = () => {
    textSettled = true;
  };
  textRequest.then(settleText, settleText);
  if (onExact) {
    keyRequest.then(
      (document) => {
        if (document && !textSettled)
          onExact({
            documents: [document],
            textLimitReached: false,
            errors: [],
            pending: true,
            exactKey: query,
          });
      },
      () => {},
    );
  }
  const [key, text] = await Promise.allSettled([keyRequest, textRequest]);
  const hits = text.status === "fulfilled" ? text.value.results : [];
  const documents = hits.map((hit) => normalizeDocument(hit.document, collection));
  const textKeys = documents.map((doc) => doc._key);
  // Preserve disagreement before deduplicating the display rows. Neither
  // request order nor the order of the replies identifies the newer value.
  const other = documents.find((doc) => doc._key === query);
  const disputedKey =
    other &&
    key.status === "fulfilled" &&
    JSON.stringify(key.value?.raw) !== JSON.stringify(other.raw)
      ? query
      : undefined;
  if (key.status === "fulfilled" && key.value) {
    documents.unshift(key.value);
  }
  const errors = [key, text].flatMap((result, index) =>
    result.status === "rejected"
      ? [
          `${index === 0 ? "Exact-key lookup" : "Text search"} failed: ${result.reason instanceof Error ? result.reason.message : "request failed"}`,
        ]
      : [],
  );
  return {
    documents: documents.filter(
      (doc, index) => documents.findIndex((other) => other._key === doc._key) === index,
    ),
    textKeys,
    disputedKey,
    exactKey: key.status === "fulfilled" && key.value ? query : undefined,
    exactFailed: key.status === "rejected",
    textFailed: text.status === "rejected",
    missingKeys: key.status === "fulfilled" && !key.value ? [query] : [],
    textLimitReached: hits.length >= COLLECTION_TEXT_LIMIT,
    errors,
  };
}

/**
 * The result of a search that was already on screen. A part that failed says
 * nothing about the rows it found before, so these stay. The document being
 * edited stays too, as it is stored now, if it no longer matches; once it is
 * deleted, it goes.
 */
export async function repeatedSearch(
  api: CogniGraphApi,
  collection: string,
  before: () => CollectionSearchResult | undefined,
  result: CollectionSearchResult,
  edited: () => string | undefined,
): Promise<CollectionSearchResult> {
  const prior = before();
  if (!prior) return result;
  const exactKey = result.exactFailed ? prior.exactKey : result.exactKey;
  const textKeys = result.textFailed ? prior.textKeys : result.textKeys;
  const missingKeys = [...(result.missingKeys ?? [])];
  const documents = [...result.documents];
  for (const old of prior.documents) {
    if (missingKeys.includes(old._key) || documents.some((doc) => doc._key === old._key)) continue;
    if (old._key === exactKey) documents.unshift(old);
    else if (textKeys?.includes(old._key)) documents.push(old);
  }
  const merged = {
    ...result,
    documents,
    exactKey,
    textKeys,
    missingKeys,
    textLimitReached: result.textFailed ? prior.textLimitReached : result.textLimitReached,
  };
  // The operator may switch editors while a read is outstanding. Resolve
  // only the current one and read at most once per previously shown row.
  const checked = new Map<string, GraphDocument>();
  for (;;) {
    const key = edited();
    if (!key || missingKeys.includes(key) || documents.some((doc) => doc._key === key))
      return merged;
    const open = before()?.documents.find((doc) => doc._key === key);
    if (!open) return merged;
    const known = checked.get(key);
    if (known) return { ...merged, documents: [...documents, known] };
    const path = `/documents/${encodeURIComponent(collection)}/${encodeURIComponent(key)}`;
    try {
      checked.set(key, normalizeDocument(await api.getExact<JsonObject>(path), collection));
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) missingKeys.push(key);
      else checked.set(key, open);
    }
  }
}

export function collectionView(
  documents: GraphDocument[],
  filters: Omit<DocumentFilters, "search">,
  paging: { page: number; pageSize: number; search: boolean; total?: number; hasNext?: boolean },
) {
  const filtered = filterDocuments(documents, { ...filters, search: "" });
  const isFiltered = filters.category !== "all" || filters.embedding !== "all";
  const { pageSize, search, total } = paging;
  const page = search
    ? Math.min(paging.page, Math.max(1, Math.ceil(filtered.length / pageSize)))
    : paging.page;
  const start = (page - 1) * pageSize;
  const visible = search ? filtered.slice(start, start + pageSize) : filtered;
  const categories = new Set(documents.map((doc) => doc.category));
  // A page-local choice remains identifiable when another page lacks it.
  if (filters.category !== "all") categories.add(filters.category);
  const range = visible.length ? `${start + 1}–${start + visible.length}` : "0";
  const summary = search
    ? `${range} of ${filtered.length} ${isFiltered ? "filtered " : ""}retrieved`
    : isFiltered
      ? `${visible.length} of ${documents.length} on this page`
      : `${range}${total === undefined ? " loaded" : ` of ${total.toLocaleString()} documents`}`;
  return {
    visible,
    page,
    categories: [...categories].sort(),
    summary,
    hasNext: search
      ? page * pageSize < filtered.length
      : (paging.hasNext ??
        (total === undefined ? documents.length >= pageSize : page * pageSize < total)),
  };
}
