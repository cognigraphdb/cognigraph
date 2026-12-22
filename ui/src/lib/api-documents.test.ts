import { describe, expect, test } from "bun:test";
import { embedDocumentRequest, embeddingSourceText, normalizeDocument } from "./api-documents.ts";
import { parseExactJson } from "./exact-json.ts";

describe("API document mapping", () => {
  test("normalizes a server document for the collection table", () => {
    const document = normalizeDocument({
      _id: "documents/alpha",
      _key: "alpha",
      title: "Alpha",
      embedding_status: "ready",
      tags: ["one", 2],
      extra: true,
    });

    expect(document.embedding).toBe("ready");
    expect(document.tags).toEqual(["one", "2"]);
    expect(document.content).toEqual({ extra: true });
  });
});

describe("embedding state normalization", () => {
  test("a stored vector reads as ready even without a status field", () => {
    const doc = normalizeDocument(
      { _key: "a", title: "A", embedding: [0.1, 0.2, 0.3] },
      "label_index",
    );
    expect(doc.embedding).toBe("ready");
    expect(doc.dimensions).toBe(3);
  });

  test("the server's vector marker reads as ready with its dimension", () => {
    // Reads leave the stored vector out and say it is there instead.
    const doc = normalizeDocument(
      { _key: "a", title: "A", _vector: { dimension: 384 }, note: "kept" },
      "docs",
    );
    expect(doc.embedding).toBe("ready");
    expect(doc.dimensions).toBe(384);
    expect(doc.content).toEqual({ note: "kept" });
  });

  test("no vector and no marker reads as missing", () => {
    expect(normalizeDocument({ _key: "a", title: "A" }, "docs").embedding).toBe("missing");
    for (const marker of [null, 3, "384", {}, { dimension: 0 }, { dimension: "384" }]) {
      const doc = normalizeDocument({ _key: "a", _vector: marker }, "docs");
      expect(doc.embedding).toBe("missing");
      expect(doc.dimensions).toBeUndefined();
    }
  });

  test("an explicit processing status wins over the vector", () => {
    const doc = normalizeDocument(
      { _key: "a", embedding_status: "processing", embedding: [0.1] },
      "docs",
    );
    expect(doc.embedding).toBe("processing");
  });

  test("the vector and its provenance text stay out of content", () => {
    const doc = normalizeDocument(
      { _key: "a", embedding: [0.1], embedding_text: "A", note: "kept" },
      "docs",
    );
    expect(doc.content).toEqual({ note: "kept" });
  });
});

describe("embedDocumentRequest", () => {
  test("derives text from title, summary, and string content fields", () => {
    const doc = normalizeDocument(
      { _key: "a", title: "Aspirin", summary: "NSAID", text: "Take with water.", count: 3 },
      "labels",
    );
    expect(embeddingSourceText(doc)).toBe("Aspirin\nNSAID\nTake with water.");
    expect(embedDocumentRequest("labels", doc)).toEqual({
      collection: "labels",
      items: [
        {
          _key: "a",
          embedding_text: "Aspirin\nNSAID\nTake with water.",
          embedding_status: "ready",
        },
      ],
      text_field: "embedding_text",
      update: true,
      expected: [
        { _key: "a", title: "Aspirin", summary: "NSAID", text: "Take with water.", count: 3 },
      ],
    });
  });

  test("sends back the copy the text came from, with exact numbers as read", () => {
    const stored = '{"_key":"n","title":"N","big":9007199254740993,"weight":1.0}';
    const doc = normalizeDocument(parseExactJson(stored) as Record<string, unknown>, "labels");
    expect(JSON.stringify(embedDocumentRequest("labels", doc))).toContain(`"expected":[${stored}]`);
  });

  test("store-managed fields are not text: every write restamps updated_at", () => {
    const doc = normalizeDocument(
      {
        _key: "a",
        _id: "docs/a",
        title: "T",
        body: "hello",
        created_at: "2026-12-19T10:00:00Z",
        updated_at: "2026-12-19T10:00:01Z",
        embedding_text: "old",
        embedding_status: "ready",
        _vector: { dimension: 2 },
      },
      "docs",
    );
    expect(embeddingSourceText(doc)).toBe("T\nhello");
  });

  test("a document with no embeddable text yields an empty source", () => {
    // Whitespace title, no summary, and only non-string content fields.
    const doc = normalizeDocument({ _key: "a", title: "  ", count: 3 }, "docs");
    expect(embeddingSourceText(doc)).toBe("");
  });
});

describe("exact numbers in a stored document", () => {
  test("labels show an exact number's text and the raw document keeps it", () => {
    const value = parseExactJson(
      '{"_key": "n", "title": 9007199254740993, "owner": 1.0, "tags": [1.0, "x"], "content": 1.0, "dimensions": 3}',
    ) as Record<string, unknown>;
    const document = normalizeDocument(value, "qa");
    expect(document.title).toBe("9007199254740993");
    expect(document.owner).toBe("1.0");
    expect(document.tags).toEqual(["1.0", "x"]);
    // An exact number is a value, not an object of fields.
    expect(document.content).toEqual({});
    expect(JSON.stringify(document.raw)).toBe(JSON.stringify(value));
  });
});
