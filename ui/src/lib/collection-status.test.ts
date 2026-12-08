import { expect, test } from "bun:test";
import { collectionStatus } from "./collection-status.ts";

const base = {
  unreachable: false,
  busy: false,
  failed: false,
  pageUnavailable: false,
  summary: "Showing 1-25",
};

test("an unreachable server never gets the filter advice for a list that was not requested", () => {
  const status = collectionStatus({ ...base, unreachable: true });
  expect(status.summary).toBe("Server unreachable");
  expect(status.empty).toContain("the server is unreachable");
  expect(status.empty).not.toContain("filters");
});

test("unreachable wins over a loading or failed state", () => {
  expect(collectionStatus({ ...base, unreachable: true, busy: true }).summary).toBe(
    "Server unreachable",
  );
  expect(collectionStatus({ ...base, unreachable: true, failed: true }).empty).toContain(
    "Check connection",
  );
});

test("loading, failed and empty views keep their own wording", () => {
  expect(collectionStatus({ ...base, busy: true })).toEqual({
    summary: "Loading documents…",
    empty: "Loading documents…",
  });
  expect(collectionStatus({ ...base, failed: true, pageUnavailable: true })).toEqual({
    summary: "Collection page unavailable",
    empty: "The request failed. Use Retry above to load this view.",
  });
  expect(collectionStatus(base)).toEqual({
    summary: "Showing 1-25",
    empty: "Change or reset the filters, or browse another collection page.",
  });
});
