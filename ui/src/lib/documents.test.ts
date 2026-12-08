import { describe, expect, test } from "bun:test";
import { normalizeDocument } from "./api-documents.ts";
import { documentDisplayJson, documentJson, filterDocuments } from "./documents.ts";
import { parseExactJson } from "./exact-json.ts";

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

describe("documentDisplayJson", () => {
  const stored = {
    _key: "vectored",
    title: "Has a vector",
    embedding: Array.from({ length: 1536 }, (_, index) => index / 1536),
    content: { body: "text" },
  };

  test("prints a stored embedding as one line, not one number per line", () => {
    const text = documentDisplayJson(normalizeDocument(stored));
    expect(text.split("\n").length).toBeLessThan(12);
    expect(JSON.parse(text).embedding).toBe("[1536 numbers, not shown]");
    expect(JSON.parse(text).content).toEqual({ body: "text" });
  });

  test("leaves the editable JSON and the stored document untouched", () => {
    const document = normalizeDocument(stored);
    documentDisplayJson(document);
    expect(JSON.parse(documentJson(document)).embedding).toHaveLength(1536);
    expect(document.raw.embedding).toHaveLength(1536);
  });

  test("a vector holding a number with a zero fraction is still a vector", () => {
    const value = parseExactJson('{"_key": "v", "embedding": [1.0, 0.5, -1.0], "ratio": 1.0}');
    const text = documentDisplayJson(normalizeDocument(value as Record<string, unknown>));
    expect(JSON.parse(text).embedding).toBe("[3 numbers, not shown]");
    expect(text).toContain('"ratio": 1.0');
  });

  test("prints an embedding that is not a list of numbers as stored", () => {
    for (const embedding of ["pending", null, [], ["a", "b"], { model: "m" }]) {
      const document = normalizeDocument({ _key: "other", embedding });
      expect(JSON.parse(documentDisplayJson(document)).embedding).toEqual(embedding);
    }
  });
});
