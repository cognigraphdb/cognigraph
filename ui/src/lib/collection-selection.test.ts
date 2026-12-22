import { expect, test } from "bun:test";
import type { GraphDocument } from "../types.ts";
import { keptSelection, matchesDeleteTarget, selectedDocument } from "./collection-selection.ts";

const doc = (key: string) =>
  ({ _id: `notes/${key}`, _key: key, title: key }) as unknown as GraphDocument;
const hits = [doc("alpha"), doc("beta")];

test("delete confirmation belongs to the collection and key, even with identical titles", () => {
  const target = { collection: "notes", key: "alpha", title: "Same" };
  const original = { ...doc("alpha"), title: "Same" };
  expect(matchesDeleteTarget(target, "notes", { ...original })).toBe(true);
  expect(matchesDeleteTarget(target, "archive", original)).toBe(false);
  expect(matchesDeleteTarget(target, "notes", undefined)).toBe(false);
  expect(matchesDeleteTarget(target, "notes", { ...doc("beta"), title: "Same" })).toBe(false);
  expect(matchesDeleteTarget(target, "notes", { ...original, title: "Renamed" })).toBe(false);
});

test("a visible selection is the selected document", () => {
  expect(selectedDocument(hits, "beta", undefined)?._key).toBe("beta");
});

test("a document created during a search is shown from its read-back, not the first hit", () => {
  const created = doc("fresh");
  expect(selectedDocument(hits, "fresh", created)).toBe(created);
});

test("a selection that is not visible shows nothing, never another row", () => {
  expect(selectedDocument(hits, "gone", undefined)).toBeUndefined();
  expect(selectedDocument(hits, "gone", doc("fresh"))).toBeUndefined();
  expect(selectedDocument(hits, undefined, undefined)).toBeUndefined();
});

test("a new page or result keeps a selection it contains", () => {
  expect(keptSelection("beta", hits, undefined)).toBe("beta");
});

test("a new page or result keeps the document just created even when it is not among the rows", () => {
  expect(keptSelection("fresh", hits, "fresh")).toBe("fresh");
});

test("otherwise the first row is selected, or nothing when there are no rows", () => {
  expect(keptSelection("gone", hits, "fresh")).toBe("alpha");
  expect(keptSelection(undefined, hits, undefined)).toBe("alpha");
  expect(keptSelection("gone", [], undefined)).toBeUndefined();
  // A row held back until a read confirms it keeps its selection.
  expect(keptSelection("held", hits, undefined, new Set(["held"]))).toBe("held");
  expect(keptSelection("gone", hits, undefined, new Set(["held"]))).toBe("alpha");
});
