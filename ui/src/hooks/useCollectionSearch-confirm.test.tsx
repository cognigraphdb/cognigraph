import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import { CogniGraphApi } from "../api/client.ts";
import { CONFIRMATION_WAIT_MS } from "../lib/acknowledged-writes.ts";
import { normalizeDocument } from "../lib/api-documents.ts";
import { reactEnvironment } from "../test/react-env.ts";
import type { GraphDocument } from "../types.ts";

// A search result that disagrees with a read recorded while it was out waits
// for a fresh read of the disputed key. A slow read holds back only that key:
// past a short wait the other rows are shown, and the disputed key shows no
// more than the screen already showed for it until its read lands.

let env: Awaited<ReturnType<typeof reactEnvironment>>;
let useCollectionSearch: typeof import("./useCollectionSearch.ts").useCollectionSearch;

beforeAll(async () => {
  env = await reactEnvironment();
  ({ useCollectionSearch } = await import("./useCollectionSearch.ts"));
});

const originalFetch = globalThis.fetch;
const unmounts: (() => void)[] = [];
afterEach(() => {
  for (const unmount of unmounts.splice(0)) unmount();
  globalThis.fetch = originalFetch;
});

const api = new CogniGraphApi({ baseUrl: "http://synthetic.invalid", token: "" });
const doc = (key: string, title: string) =>
  normalizeDocument({ _key: key, _id: `qa/${key}`, title }, "qa");
let seen: ReturnType<typeof useCollectionSearch> | undefined;
let editing: string | undefined;

/** What the screen was told was read missing, per report. */
let missingReports: string[][] = [];
/** Whether the exact read of the searched key finds it missing. */
let exactMissing = false;
let confirmMoved: ((key: string) => Promise<void>) | undefined;
function Probe() {
  seen = useCollectionSearch(
    api,
    "qa",
    "nebula",
    "online",
    () => editing,
    () => (_rows, missing) => {
      if (missing?.length) missingReports.push([...missing]);
    },
    confirmMoved,
  );
  return null;
}

const wait = (ms: number) => env.React.act(() => Bun.sleep(ms));
const rows = () => seen?.result?.documents.map((row) => `${row._key}:${row.title}`);

/** The exact read answers at once; the text search waits for the returned
 * function. Its hits are the versions stored when the search began. */
async function heldSearch(hits: string[]) {
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  globalThis.fetch = (async (url) => {
    if (new URL(String(url)).pathname === "/api/search/text") {
      await gate;
      return Response.json({ results: hits.map((key) => ({ document: original[key] })) });
    }
    if (exactMissing) return Response.json({ error: "not found" }, { status: 404 });
    return Response.json(original.nebula);
  }) as typeof fetch;
  confirmMoved = undefined;
  missingReports = [];
  const { unmount } = await env.mount(env.React.createElement(Probe));
  unmounts.push(unmount);
  await wait(400);
  if (!exactMissing) expect(rows()).toEqual(["nebula:Nebula original"]);
  return async () => {
    release();
    await wait(20);
  };
}

const original: Record<string, Record<string, string>> = {
  nebula: { _key: "nebula", _id: "qa/nebula", title: "Nebula original" },
  other: { _key: "other", _id: "qa/other", title: "Mentions nebula" },
};

/** A confirmation read held until `land` records what it read, or `fail`
 * ends it with nothing recorded. */
function heldConfirmation() {
  const asked: string[] = [];
  let finish: (record?: () => void) => void = () => {};
  const confirm = (key: string) => {
    asked.push(key);
    return new Promise<void>((resolve) => {
      finish = (record) => {
        record?.();
        resolve();
      };
    });
  };
  const end = (record?: () => void) =>
    env.React.act(async () => {
      finish(record);
      await Bun.sleep(20);
    });
  return {
    asked,
    confirm,
    land: (key: string, stored: GraphDocument | null) => end(() => seen?.applyWrite(key, stored)),
    fail: () => end(),
  };
}

describe("a search result whose confirmation read is slow", () => {
  test("shows the undisputed rows past the wait, the disputed one as it was on screen", async () => {
    editing = undefined;
    const finish = await heldSearch(["nebula", "other"]);
    const check = heldConfirmation();
    // A read of nebula lands while the text search is out and disagrees with it.
    await env.React.act(async () =>
      seen?.applyWrite("nebula", doc("nebula", "Nebula read"), check.confirm),
    );
    await finish();
    expect(check.asked).toEqual(["nebula"]);
    // Within the wait nothing changes: a quick confirmation shows one result.
    expect(rows()).toEqual(["nebula:Nebula read"]);
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["nebula:Nebula read", "other:Mentions nebula"]);
    expect(seen?.searching).toBe(true);

    await check.land("nebula", doc("nebula", "Nebula confirmed"));
    expect(rows()).toEqual(["nebula:Nebula confirmed", "other:Mentions nebula"]);
    expect(seen?.searching).toBe(false);
  });

  test("withholds a disputed hit that was not on screen until its read lands", async () => {
    editing = undefined;
    const finish = await heldSearch(["nebula", "other"]);
    const check = heldConfirmation();
    // A conflict said `other` is stored in a version not read yet.
    await env.React.act(async () => seen?.dispute("other", check.confirm));
    await finish();
    expect(check.asked).toEqual(["other"]);
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["nebula:Nebula original"]);
    expect(seen?.result?.missingKeys ?? []).not.toContain("other");

    await check.land("other", doc("other", "Other confirmed"));
    expect(rows()).toEqual(["nebula:Nebula original", "other:Other confirmed"]);
  });

  test("a confirmation that finds the document deleted removes it after the early rows", async () => {
    editing = undefined;
    const finish = await heldSearch(["nebula", "other"]);
    const check = heldConfirmation();
    await env.React.act(async () =>
      seen?.applyWrite("nebula", doc("nebula", "Nebula read"), check.confirm),
    );
    await finish();
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["nebula:Nebula read", "other:Mentions nebula"]);

    await check.land("nebula", null);
    expect(rows()).toEqual(["other:Mentions nebula"]);
  });

  test("an open editor keeps its version while the read is pending and after it fails", async () => {
    editing = "nebula";
    const finish = await heldSearch(["nebula", "other"]);
    const check = heldConfirmation();
    await env.React.act(async () =>
      seen?.applyWrite("nebula", doc("nebula", "Nebula read"), check.confirm),
    );
    await finish();
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect(rows()).toEqual(["nebula:Nebula read", "other:Mentions nebula"]);
    expect(seen?.result?.exactKey).toBe("nebula");

    // The read failed: it records nothing, and only the editor keeps the
    // version read while the search was out.
    await check.fail();
    expect(rows()).toEqual(["nebula:Nebula read", "other:Mentions nebula"]);
    expect(seen?.searching).toBe(false);
  });

  test("without an editor, a failed read ends as it would have without the early rows", async () => {
    editing = undefined;
    const finish = await heldSearch(["nebula", "other"]);
    const check = heldConfirmation();
    await env.React.act(async () =>
      seen?.applyWrite("nebula", doc("nebula", "Nebula read"), check.confirm),
    );
    await finish();
    await wait(CONFIRMATION_WAIT_MS + 100);
    await check.fail();
    // The result held the key, so the version read meanwhile still replaces
    // its row, as when the failed read is answered within the wait.
    expect(rows()).toEqual(["nebula:Nebula read", "other:Mentions nebula"]);
  });

  test("a held-back hit is reported to the screen, so its selection stays", async () => {
    editing = undefined;
    exactMissing = false;
    const finish = await heldSearch(["nebula", "other"]);
    const check = heldConfirmation();
    await env.React.act(async () => seen?.dispute("other", check.confirm));
    await finish();
    await wait(CONFIRMATION_WAIT_MS + 100);
    expect([...(seen?.unsettled ?? [])]).toEqual(["other"]);
    await check.land("other", doc("other", "Other confirmed"));
    expect(seen?.unsettled).toBeUndefined();
  });

  test("a missing key is reported once, not again with the full result", async () => {
    editing = undefined;
    exactMissing = true;
    try {
      const finish = await heldSearch(["other"]);
      const check = heldConfirmation();
      await env.React.act(async () =>
        seen?.applyWrite("other", doc("other", "Other read"), check.confirm),
      );
      await finish();
      await wait(CONFIRMATION_WAIT_MS + 100);
      await check.land("other", doc("other", "Other confirmed"));
      expect(rows()).toEqual(["other:Other confirmed"]);
      expect(missingReports).toEqual([["nebula"]]);
    } finally {
      exactMissing = false;
    }
  });
});

for (const outcome of ["missing", "unknown", "cancelled"]) {
  test(`a draft opened while another search hit is checked survives a lost match: ${outcome}`, async () => {
    editing = undefined;
    const release = await heldSearch(["other"]);
    await release();
    const moved = heldConfirmation();
    const check = heldConfirmation();
    globalThis.fetch = (async (url) =>
      new URL(String(url)).pathname === "/api/search/text"
        ? Response.json({ results: [{ document: { ...original.nebula, title: "new" } }] })
        : Response.json(original.nebula)) as typeof fetch;
    confirmMoved = (key) => (key === "nebula" ? check.confirm(key) : moved.confirm(key));
    await env.React.act(async () => seen?.retry());
    await wait(400);
    expect(check.asked).toEqual(["nebula"]);
    editing = "other";
    if (outcome !== "missing") {
      await wait(CONFIRMATION_WAIT_MS + 100);
      expect(rows()).toContain("other:Mentions nebula");
      if (outcome === "cancelled") editing = undefined;
    }
    await check.land("nebula", doc("nebula", "verified"));
    expect(rows()).toEqual(
      outcome === "cancelled" ? ["nebula:verified"] : ["nebula:verified", "other:Mentions nebula"],
    );
    expect(moved.asked).toEqual(["other"]);
    if (outcome === "missing") await moved.land("other", null);
    else await moved.fail();
    expect(rows()?.includes("other:Mentions nebula")).toBe(outcome === "unknown");
  });
}

test("a repeated search does not keep the edited row its exact read found missing", async () => {
  editing = undefined;
  const release = await heldSearch(["nebula"]);
  await release();
  expect(rows()).toEqual(["nebula:Nebula original"]);
  editing = "nebula";
  globalThis.fetch = (async (url) =>
    new URL(String(url)).pathname === "/api/search/text"
      ? Response.json({ results: [] })
      : Response.json({ error: "not found" }, { status: 404 })) as typeof fetch;
  await env.React.act(async () => seen?.retry());
  await wait(400);
  expect(rows()).toEqual([]);
  expect(missingReports).toContainEqual(["nebula"]);
});

for (const outcome of ["missing", "unknown", "renamed"]) {
  test(`an editor already open when a text hit disappears: ${outcome}`, async () => {
    editing = undefined;
    const release = await heldSearch(["other"]);
    await release();
    editing = "other";
    const moved = heldConfirmation();
    confirmMoved = moved.confirm;
    globalThis.fetch = (async (url) =>
      new URL(String(url)).pathname === "/api/search/text"
        ? Response.json({ results: [] })
        : Response.json(original.nebula)) as typeof fetch;
    await env.React.act(async () => seen?.retry());
    await wait(400);
    expect(moved.asked).toEqual(["other"]);
    expect(rows()).toContain("other:Mentions nebula");
    if (outcome === "missing") await moved.land("other", null);
    else if (outcome === "renamed") await moved.land("other", doc("other", "Renamed"));
    else await moved.fail();
    expect(rows()).toEqual(
      outcome === "missing"
        ? ["nebula:Nebula original"]
        : [
            "nebula:Nebula original",
            outcome === "renamed" ? "other:Renamed" : "other:Mentions nebula",
          ],
    );
    expect(seen?.unverifiedEditor).toBe(outcome === "unknown" ? "other" : undefined);
    editing = undefined;
  });
}

test("an edited hit that a repeat still finds is listed once and not read again", async () => {
  editing = undefined;
  const release = await heldSearch(["other"]);
  await release();
  editing = "other";
  const moved = heldConfirmation();
  confirmMoved = moved.confirm;
  await env.React.act(async () => seen?.retry());
  await wait(400);
  expect(rows()).toEqual(["nebula:Nebula original", "other:Mentions nebula"]);
  expect(moved.asked).toEqual([]);
  expect(seen?.unverifiedEditor).toBeUndefined();
  editing = undefined;
});

test("a read begun under an earlier search does not verify an editor its repeat left unconfirmed", async () => {
  editing = undefined;
  const release = await heldSearch(["other"]);
  await release();
  const early = seen?.readObservation();
  editing = "other";
  const moved = heldConfirmation();
  confirmMoved = moved.confirm;
  globalThis.fetch = (async (url) =>
    new URL(String(url)).pathname === "/api/search/text"
      ? Response.json({ results: [] })
      : Response.json(original.nebula)) as typeof fetch;
  await env.React.act(async () => seen?.retry());
  await wait(400);
  await moved.fail();
  expect(seen?.searching).toBe(false);
  expect(seen?.unverifiedEditor).toBe("other");
  expect(early?.cancelled()).toBe(true);

  await env.React.act(async () =>
    seen?.applyWrite("other", doc("other", "Read earlier"), moved.confirm, early?.answered, true),
  );
  expect(rows()).toContain("other:Read earlier");
  expect(seen?.unverifiedEditor).toBe("other");
  const current = seen?.readObservation();
  await env.React.act(async () =>
    seen?.applyWrite("other", doc("other", "Read now"), moved.confirm, current?.answered),
  );
  expect(seen?.unverifiedEditor).toBeUndefined();
  editing = undefined;
});
