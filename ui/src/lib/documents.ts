import type { GraphDocument } from "../types.ts";
import { isExactNumber } from "./exact-json.ts";

export interface DocumentFilters {
  search: string;
  category: string;
  embedding: string;
}

export function filterDocuments(
  documents: GraphDocument[],
  { search, category, embedding }: DocumentFilters,
): GraphDocument[] {
  const needle = search.trim().toLocaleLowerCase();

  return documents.filter((document) => {
    const matchesSearch =
      needle.length === 0 ||
      document.title.toLocaleLowerCase().includes(needle) ||
      document._key.toLocaleLowerCase().includes(needle);
    const matchesCategory = category === "all" || document.category === category;
    const matchesEmbedding = embedding === "all" || document.embedding === embedding;

    return matchesSearch && matchesCategory && matchesEmbedding;
  });
}

export function documentJson(document: GraphDocument): string {
  return JSON.stringify(document.raw, null, 2);
}

/** The inspector's read-only JSON: the stored document, with a stored
 * embedding vector shown as its length instead of one number per line. */
export function documentDisplayJson(document: GraphDocument): string {
  const { embedding } = document.raw;
  if (!isVector(embedding)) return documentJson(document);
  return JSON.stringify(
    { ...document.raw, embedding: `[${embedding.length} numbers, not shown]` },
    null,
    2,
  );
}

function isVector(value: unknown): value is unknown[] {
  return (
    Array.isArray(value) &&
    value.length > 0 &&
    value.every((item) => typeof item === "number" || isExactNumber(item))
  );
}
