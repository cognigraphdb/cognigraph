import type { GraphDocument, JsonObject } from "../types.ts";
import { cloneExact, exactText, isExactNumber } from "./exact-json.ts";

export function normalizeDocument(value: JsonObject, collection = "documents"): GraphDocument {
  const key = exactText(value._key ?? crypto.randomUUID());
  // A stored vector IS the embedding state — an explicit status field only
  // refines it (e.g. "processing"); its absence must not read as "missing".
  // Reads leave the vector out and carry the server's read-only `_vector`
  // marker instead; a document written with `embedding` inline still counts.
  const vector = Array.isArray(value.embedding) ? value.embedding : undefined;
  const marked = markedDimension(value._vector);
  const dimension = marked ?? (vector && vector.length > 0 ? vector.length : undefined);
  const embeddingValue = value.embedding_status ?? value.embeddingState;
  const embedding =
    embeddingValue === "ready" || embeddingValue === "processing"
      ? embeddingValue
      : dimension !== undefined
        ? "ready"
        : "missing";
  const known = new Set([
    "_id",
    "_key",
    "title",
    "category",
    "summary",
    "owner",
    "tags",
    "createdAt",
    "updatedAt",
    // Stored by the server on every write, not content: in the text they
    // would make each embedding describe a version its own write replaces.
    "created_at",
    "updated_at",
    "embedding_status",
    "embeddingState",
    // Embedding infrastructure, not document content: keeping the vector
    // out of the remainder keeps the JSON tab readable and stops inspector
    // saves from copying it into a `content` object.
    "embedding",
    "_vector",
    "embedding_text",
    "model",
    "dimensions",
    "content",
  ]);
  const remainder = Object.fromEntries(Object.entries(value).filter(([name]) => !known.has(name)));
  return {
    raw: cloneExact(value),
    _id: exactText(value._id ?? `${collection}/${key}`),
    _key: key,
    title: exactText(value.title ?? value.name ?? key),
    category: exactText(value.category ?? "uncategorized"),
    summary: exactText(value.summary ?? value.description ?? ""),
    owner: exactText(value.owner ?? "—"),
    tags: Array.isArray(value.tags) ? value.tags.map(exactText) : [],
    createdAt: exactText(value.createdAt ?? value.created_at ?? "—"),
    updatedAt: exactText(value.updatedAt ?? value.updated_at ?? "—"),
    embedding,
    model: typeof value.model === "string" ? value.model : undefined,
    dimensions: typeof value.dimensions === "number" ? value.dimensions : dimension,
    content: isObject(value.content) ? value.content : remainder,
  };
}

/// The dimension the server's `_vector` marker names, when it is a positive
/// integer; anything else is not a marker.
function markedDimension(marker: unknown): number | undefined {
  if (!isObject(marker)) return undefined;
  const { dimension } = marker;
  return typeof dimension === "number" && Number.isInteger(dimension) && dimension > 0
    ? dimension
    : undefined;
}

/// The text an embedding is generated from: title, summary, and the
/// document's string content fields. Empty when the document has no
/// embeddable text.
export function embeddingSourceText(document: GraphDocument): string {
  const parts = [document.title, document.summary];
  if (typeof document.raw.content === "string") parts.push(document.raw.content);
  for (const value of Object.values(document.content)) {
    if (typeof value === "string") parts.push(value);
  }
  return parts
    .map((part) => part.trim())
    .filter(Boolean)
    .join("\n");
}

/// POST /documents/embed body that re-embeds one existing document: the
/// derived text is recorded under `embedding_text` (provenance of what was
/// embedded) rather than overwriting any document field. `update` merges into
/// the stored document only: one deleted meanwhile is not created again.
/// `expected` is the copy the text was derived from; the server refuses with
/// 409 when the stored document no longer matches it.
export function embedDocumentRequest(collection: string, document: GraphDocument): JsonObject {
  return {
    collection,
    items: [
      {
        _key: document._key,
        embedding_text: embeddingSourceText(document),
        embedding_status: "ready",
      },
    ],
    text_field: "embedding_text",
    update: true,
    expected: [document.raw],
  };
}

function isObject(value: unknown): value is JsonObject {
  return (
    typeof value === "object" && value !== null && !Array.isArray(value) && !isExactNumber(value)
  );
}
