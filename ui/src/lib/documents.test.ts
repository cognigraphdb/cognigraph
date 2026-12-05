import { describe, expect, test } from "bun:test";
import { normalizeDocument } from "./api-documents.ts";
import { filterDocuments } from "./documents.ts";

// Synthetic documents: one per combination the filters must tell apart.
const initialDocuments = [
  {
    _key: "doc_7f3a9c1e8b2d",
    title: "Q2 2026 Product Strategy",
    category: "strategy",
    embedding_status: "ready",
  },
  {
    _key: "doc_e6b2c8f7a1d4",
    title: "Integrations Roadmap",
    category: "strategy",
    embedding_status: "ready",
  },
  {
    _key: "doc_3a4b5c6d7e8f",
    title: "Product Launch Checklist",
    category: "documentation",
    embedding_status: "ready",
  },
  {
    _key: "doc_9c8d7e6f5a4b",
    title: "Product Pricing Notes",
    category: "strategy",
    embedding_status: "processing",
  },
  {
    _key: "doc_91b2d6e7f3a4",
    title: "Postmortem: Search Latency Issue",
    category: "postmortem",
    embedding_status: "processing",
  },
].map((document) => normalizeDocument(document));

describe("filterDocuments", () => {
  test("combines search, category, and embedding filters", () => {
    const result = filterDocuments(initialDocuments, {
      search: "product",
      category: "strategy",
      embedding: "ready",
    });

    expect(result.map((document) => document.title)).toEqual(["Q2 2026 Product Strategy"]);
  });

  test("finds documents by key", () => {
    const result = filterDocuments(initialDocuments, {
      search: "91b2d6e7",
      category: "all",
      embedding: "all",
    });

    expect(result).toHaveLength(1);
    expect(result[0]?.category).toBe("postmortem");
  });
});
