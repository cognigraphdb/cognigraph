import { describe, expect, test } from "bun:test";
import type { DocumentDraft } from "../types.ts";
import { documentCreateBody } from "./document-create.ts";

describe("document create body", () => {
  test("carries the target collection and exactly the fields the dialog collects", () => {
    const draft: DocumentDraft = {
      title: "Synthetic",
      category: "research",
      summary: "Entered text",
    };
    expect(documentCreateBody("qa_sources", draft)).toEqual({
      collection: "qa_sources",
      title: "Synthetic",
      category: "research",
      summary: "Entered text",
    });
  });
  test("adds no owner, status, tags, timestamps or embedding state", () => {
    const body = documentCreateBody("qa_sources", { title: "T", category: "policy", summary: "" });
    for (const field of ["owner", "tags", "createdAt", "updatedAt", "embedding_status", "content"])
      expect(body).not.toHaveProperty(field);
  });
  test("ignores properties that are not dialog fields, even if present at runtime", () => {
    const draft = { title: "T", category: "policy", summary: "S", owner: "someone", _key: "x" };
    expect(Object.keys(documentCreateBody("qa_sources", draft as DocumentDraft)).sort()).toEqual([
      "category",
      "collection",
      "summary",
      "title",
    ]);
  });
});
