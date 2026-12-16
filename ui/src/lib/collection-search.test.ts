import { afterEach, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { normalizeDocument } from "./api-documents.ts";
import { collectionView, loadCollectionSearch, repeatedSearch } from "./collection-search.ts";

const originalFetch = globalThis.fetch;
afterEach(() => {
  globalThis.fetch = originalFetch;
});
const api = new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "" });
const docs = Array.from({ length: 125 }, (_, i) =>
  normalizeDocument(
    {
      _key: `item-${i}`,
      title: `Constellation ${i}`,
      category: i < 25 ? "first-page" : "later-only",
      embedding_status: i < 25 ? "missing" : "ready",
    },
    "qa",
  ),
);
const all = { category: "all", embedding: "all" };
const paging = { page: 1, pageSize: 25, search: false, total: 125 };

describe("bounded collection search", () => {
  test("125 available text matches remain a labelled cap with an additional exact key", async () => {
    const requests: string[] = [];
    globalThis.fetch = (async (url, init) => {
      const path = new URL(String(url)).pathname;
      requests.push(path);
      if (path === "/api/search/text") {
        const body = JSON.parse(String(init?.body));
        expect(body).toEqual({
          collection: "qa",
          query: "constellation",
          fields: ["title", "content", "summary", "text"],
          limit: 100,
        });
        return Response.json({
          results: docs.slice(0, body.limit).map((doc) => ({ document: doc.raw })),
          count: 100,
        });
      }
      return Response.json({ _key: "constellation", title: "Exact key" });
    }) as typeof fetch;
    const result = await loadCollectionSearch(api, "qa", "constellation");
    expect(requests.sort()).toEqual(["/api/documents/qa/constellation", "/api/search/text"]);
    expect(result.documents).toHaveLength(101);
    expect(result.documents[0]?._key).toBe("constellation");
    expect(result.textLimitReached).toBe(true);
    expect(result.errors).toEqual([]);
    const view = collectionView(result.documents, all, { ...paging, search: true });
    expect(view.summary).toBe("1–25 of 101 retrieved");
    expect(view.hasNext).toBe(true);
    expect(
      collectionView(result.documents, all, { ...paging, search: true, page: 5 }).summary,
    ).toBe("101–101 of 101 retrieved");
  });

  test("an exact key within text results is deduplicated and keeps its direct read", async () => {
    globalThis.fetch = (async (url) =>
      Response.json(
        String(url).endsWith("/search/text")
          ? { results: [{ document: { _key: "item-0", title: "Search copy" } }] }
          : { _key: "item-0", title: "Direct read" },
      )) as typeof fetch;
    const result = await loadCollectionSearch(api, "qa", "item-0");
    expect(result.documents.map((doc) => doc.title)).toEqual(["Direct read"]);
    expect(result.textLimitReached).toBe(false);
  });

  test("only a key 404 is a normal absence; failed text search remains explicit", async () => {
    globalThis.fetch = (async (url) =>
      String(url).endsWith("/search/text")
        ? Response.json({ error: "Unavailable" }, { status: 503 })
        : Response.json({ error: "Not found" }, { status: 404 })) as typeof fetch;
    const result = await loadCollectionSearch(api, "qa", "missing");
    expect(result.documents).toEqual([]);
    expect(result.errors).toEqual(["Text search failed: Unavailable"]);
  });

  test("denied exact-key lookup does not hide successful text hits or the failure", async () => {
    globalThis.fetch = (async (url) =>
      String(url).endsWith("/search/text")
        ? Response.json({ results: [{ document: docs[0]?.raw }] })
        : Response.json({ error: "Forbidden" }, { status: 403 })) as typeof fetch;
    const result = await loadCollectionSearch(api, "qa", "term");
    expect(result.documents).toHaveLength(1);
    expect(result.errors).toEqual(["Exact-key lookup failed: Forbidden"]);
  });

  test("exact key survives failed text search, and a retry can replace partial results", async () => {
    let fail = true;
    globalThis.fetch = (async (url) =>
      String(url).endsWith("/search/text")
        ? fail
          ? Response.json({ error: "Unavailable" }, { status: 503 })
          : Response.json({ results: [{ document: docs[0]?.raw }] })
        : Response.json({ _key: "exact" })) as typeof fetch;
    const partial = await loadCollectionSearch(api, "qa", "exact");
    expect(partial.documents.map((doc) => doc._key)).toEqual(["exact"]);
    expect(partial.errors).toHaveLength(1);
    fail = false;
    const recovered = await loadCollectionSearch(api, "qa", "exact");
    expect(recovered.documents).toHaveLength(2);
    expect(recovered.errors).toEqual([]);
  });
});

describe("page-local filters and retrieved-result pagination", () => {
  test("a filtered-empty first page still advances to later embedding states", () => {
    const ready = { ...all, embedding: "ready" };
    const first = collectionView(docs.slice(0, 25), ready, paging);
    expect(first.visible).toEqual([]);
    expect(first.categories).toEqual(["first-page"]);
    expect(first.summary).toBe("0 of 25 on this page");
    expect(first.hasNext).toBe(true);
    const second = collectionView(docs.slice(25, 50), ready, { ...paging, page: 2 });
    expect(second.visible).toHaveLength(25);
    expect(second.categories).toEqual(["later-only"]);
    expect(second.summary).toBe("25 of 25 on this page");
  });

  test("without a catalog total, next-page availability uses unfiltered rows", () => {
    const view = collectionView(
      docs.slice(0, 25),
      { ...all, category: "later-only" },
      { ...paging, total: undefined },
    );
    expect(view.hasNext).toBe(true);
    expect(view.summary).toBe("0 of 25 on this page");
    expect(view.categories).toEqual(["first-page", "later-only"]);
  });

  test("retrieved filters apply before paging and clamp a now-out-of-range page", () => {
    const view = collectionView(
      docs.slice(0, 100),
      { ...all, category: "first-page" },
      { ...paging, search: true, page: 4 },
    );
    expect(view.page).toBe(1);
    expect(view.visible).toHaveLength(25);
    expect(view.summary).toBe("1–25 of 25 filtered retrieved");
    expect(view.hasNext).toBe(false);
  });

  test("reset restores full page counts; a terminal page cannot advance", () => {
    const first = collectionView(docs.slice(0, 25), all, paging);
    expect(first.summary).toBe("1–25 of 125 documents");
    const last = collectionView(docs.slice(100), all, { ...paging, page: 5 });
    expect(last.summary).toBe("101–125 of 125 documents");
    expect(last.hasNext).toBe(false);
  });

  test("zero retrieved matches stays distinct from the collection total", () => {
    const empty = collectionView([], all, { ...paging, search: true });
    expect(empty.summary).toBe("0 of 0 retrieved");
    expect(empty.hasNext).toBe(false);
  });
});

describe("exact key before the text search", () => {
  const wide = { _key: "wide", _id: "qa/wide", title: "Wide numbers" };
  const other = { _key: "other", _id: "qa/other", title: "Mentions wide" };
  // A text search that answers only when the test lets it, as a first search
  // does while the server builds the collection's text index.
  const stub = (keyStatus: 200 | 404) => {
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    let keyServed: () => void = () => {};
    const keyDone = new Promise<void>((resolve) => {
      keyServed = resolve;
    });
    globalThis.fetch = (async (url) => {
      const path = new URL(String(url)).pathname;
      if (path === "/api/search/text") {
        await gate;
        return Response.json({ results: [{ document: other }, { document: wide }] });
      }
      queueMicrotask(keyServed);
      return keyStatus === 200
        ? Response.json(wide)
        : Response.json({ error: "Document not found" }, { status: 404 });
    }) as typeof fetch;
    return { release, keyDone };
  };

  test("the exact-key document is reported while the text search is still running", async () => {
    const { release } = stub(200);
    const early: Array<{ keys: string[]; pending: boolean | undefined }> = [];
    let reported: () => void = () => {};
    const first = new Promise<void>((resolve) => {
      reported = resolve;
    });
    const done = loadCollectionSearch(api, "qa", "wide", (result) => {
      early.push({ keys: result.documents.map((doc) => doc._key), pending: result.pending });
      reported();
    });
    await first;
    expect(early).toEqual([{ keys: ["wide"], pending: true }]);
    release();
    const result = await done;
    expect(result.documents.map((doc) => doc._key)).toEqual(["wide", "other"]);
    expect(result.pending).toBeUndefined();
    expect(early).toHaveLength(1);
  });

  test("a key that is not a document reports nothing early", async () => {
    const { release, keyDone } = stub(404);
    let calls = 0;
    const done = loadCollectionSearch(api, "qa", "wide", () => {
      calls += 1;
    });
    await keyDone;
    await Bun.sleep(5);
    release();
    await done;
    expect(calls).toBe(0);
  });

  test("a text search that answers first leaves nothing to report early", async () => {
    globalThis.fetch = (async (url) => {
      if (new URL(String(url)).pathname === "/api/search/text")
        return Response.json({ results: [{ document: other }, { document: wide }] });
      await Bun.sleep(20);
      return Response.json(wide);
    }) as typeof fetch;
    let calls = 0;
    const result = await loadCollectionSearch(api, "qa", "wide", () => {
      calls += 1;
    });
    expect(result.documents.map((doc) => doc._key)).toEqual(["wide", "other"]);
    expect(calls).toBe(0);
  });
});

describe("a search repeated while its rows are on screen", () => {
  const [first, second, third] = docs as [(typeof docs)[0], (typeof docs)[0], (typeof docs)[0]];
  const found = (documents: typeof docs, errors: string[] = []) => ({
    documents,
    textKeys: documents.map((doc) => doc._key),
    textFailed: errors.length > 0,
    textLimitReached: false,
    errors,
  });
  const repeat = async (result: ReturnType<typeof found>, edited?: string) =>
    (
      await repeatedSearch(
        api,
        "qa",
        () => found([first, second]),
        result,
        () => edited,
      )
    ).documents.map((document) => document._key);
  let reads: string[] = [];
  const answer = (response: () => Response) => {
    reads = [];
    globalThis.fetch = (async (url) => {
      reads.push(new URL(String(url)).pathname);
      return response();
    }) as typeof fetch;
  };

  test("rows that no longer match go, and nothing is read for them", async () => {
    answer(() => Response.json({}));
    expect(await repeat(found([third]))).toEqual([third._key]);
    expect(await repeat(found([first]), first._key)).toEqual([first._key]);
    expect(reads).toEqual([]);
  });

  test("a failed part keeps the rows it had found, once each", async () => {
    answer(() => Response.json({}));
    expect(await repeat(found([second], ["Text search failed"]))).toEqual([
      second._key,
      first._key,
    ]);
    expect(reads).toEqual([]);
  });

  test("the edited document stays until it is deleted", async () => {
    answer(() => Response.json({ _key: second._key, title: "Renamed" }));
    expect(await repeat(found([third]), second._key)).toEqual([third._key, second._key]);
    expect(reads).toEqual([`/api/documents/qa/${second._key}`]);
    answer(() => Response.json({ error: "unavailable" }, { status: 503 }));
    expect(await repeat(found([]), second._key)).toEqual([second._key]);
    answer(() => Response.json({ error: "not found" }, { status: 404 }));
    expect(await repeat(found([third]), second._key)).toEqual([third._key]);
  });
});

test("partial retries retain only the failed source and never accumulate hits", async () => {
  const request = async (exact: number, offset: number | null) => {
    globalThis.fetch = (async (url) => {
      const unavailable = () => Response.json({ error: "unavailable" }, { status: 503 });
      if (String(url).endsWith("/search/text"))
        return offset === null
          ? unavailable()
          : Response.json({
              results: docs.slice(offset, offset + 100).map((doc) => ({ document: doc.raw })),
            });
      if (exact === 503) return unavailable();
      return exact === 404 ? Response.json({}, { status: 404 }) : Response.json(docs[0]?.raw);
    }) as typeof fetch;
    return loadCollectionSearch(api, "qa", "item-0");
  };
  let shown = await request(200, 0);
  const retry = async (exact: number, offset: number | null) => {
    shown = await repeatedSearch(
      api,
      "qa",
      () => shown,
      await request(exact, offset),
      () => undefined,
    );
    expect(new Set(shown.documents.map((doc) => doc._key)).size).toBe(shown.documents.length);
  };
  for (const start of [1, 10, 20, 25]) {
    await retry(503, start);
    expect(shown.documents).toHaveLength(101);
    expect(shown.documents[1]?._key).toBe(`item-${start}`);
  }
  for (const status of [404, 200, 404]) {
    await retry(status, null);
    expect(shown.documents).toHaveLength(status === 404 ? 100 : 101);
    expect(shown.textLimitReached).toBe(true);
  }
  await retry(404, 124);
  expect(shown.documents.map((doc) => doc._key)).toEqual(["item-124"]);
  expect(shown.textLimitReached).toBe(false);
  expect(shown.errors).toEqual([]);
});
