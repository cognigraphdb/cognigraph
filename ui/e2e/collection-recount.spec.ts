import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, HeldRequest, holdNext, row, search } from "./held-requests.ts";

// The collection count is read when the collection opens and after the
// Console's own writes. A search can show what another writer did since:
// more hits than the count, or a document the Console saw deleted. Either
// reads the count again; an ordinary search does not.

const count = (page: Page) => page.getByText(/JSON collection/);
const summary = (page: Page) => page.locator(".pagination-summary");

function writer(request: APIRequestContext, headers: Record<string, string>, collection: string) {
  return async (key: string, title: string) => {
    const response = await request.post("/api/documents", {
      headers,
      data: { collection, _key: key, title },
    });
    expect(response.status()).toBe(200);
  };
}

async function deleteInConsole(page: Page, key: string) {
  await row(page, key).click();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
  await expect(row(page, key)).toHaveCount(0);
}

/** Counts the collection-count reads sent from now on. */
function countReads(page: Page) {
  let reads = 0;
  page.on("request", (request) => {
    if (new URL(request.url()).pathname === "/api/collections") reads += 1;
  });
  return () => reads;
}

test("a search showing a document recreated after its deletion counts it again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "First title");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("1 documents");
  await deleteInConsole(page, "alpha");
  await expect(count(page)).toContainText("0 documents");

  await create("alpha", "Second title");
  await search(page, "alpha");
  await expectRows(page, ["alpha"]);
  await expect(summary(page)).toContainText("1–1 of 1 retrieved");
  await expect(count(page)).toContainText("1 documents");
});

test("a recreated document counts again when the search holds no more hits than the count", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "First title");
  await create("beta", "Unrelated");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("2 documents");
  await deleteInConsole(page, "alpha");
  await expect(count(page)).toContainText("1 documents");

  await create("alpha", "Second title");
  await search(page, "alpha");
  await expectRows(page, ["alpha"]);
  await expect(count(page)).toContainText("2 documents");
});

test("a search with more hits than the count reads the count again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "Alpha first");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("1 documents");

  // Another writer adds two matching documents; the count is not read again.
  await create("beta", "Alpha second");
  await create("gamma", "Alpha third");
  await search(page, "alpha");
  await expect(summary(page)).toContainText("1–3 of 3 retrieved");
  await expect(count(page)).toContainText("3 documents");
});

test("an ordinary search does not read the count again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "Alpha first");
  await create("beta", "Unrelated");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("2 documents");
  await expectRows(page, ["alpha", "beta"]);
  const reads = countReads(page);

  await search(page, "alpha");
  await expectRows(page, ["alpha"]);
  await expect(summary(page)).toContainText("1–1 of 1 retrieved");
  // Past the search debounce and any count read it would have started.
  await page.waitForTimeout(800);
  expect(reads()).toBe(0);
  await expect(count(page)).toContainText("2 documents");
});

test("the same excess on a later search reads the count again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "Alpha first");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("1 documents");
  for (const key of ["beta", "gamma"]) {
    await create(key, "Alpha also");
    await search(page, "alpha");
    await expectRows(page, ["alpha", key]);
    await expect(count(page)).toContainText("2 documents");
    await deleteInConsole(page, key);
    await expect(count(page)).toContainText("1 documents");
    await search(page, "");
    await expect(summary(page)).toContainText("of 1 documents");
  }
});

test("a late opening catalog is checked against the hits already shown", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "Alpha first");
  // Hold every opening catalog response. A production mount can read it
  // just once. The request after release must be a fresh recount.
  const opening = new HeldRequest();
  let released = false;
  await page.route("**/api/collections", (route) =>
    released ? route.continue() : opening.run(route),
  );
  await page.goto(`/collections/${collection}`);
  await login(page);
  await opening.commit();
  await create("beta", "Alpha second");
  await search(page, "alpha");
  await expectRows(page, ["alpha", "beta"]);
  await expect(count(page)).toContainText("Document count unavailable");
  const fresh = page.waitForRequest((r) => r.url().endsWith("/api/collections"));
  released = true;
  await opening.answer();
  await fresh;
  await expect(count(page)).toContainText("2 documents");
});

test("a failed recount waits for fresh hits before trying again", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const create = writer(request, admin, collection);
  await create("alpha", "Alpha Beta first");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("1 documents");
  const reads = countReads(page);
  await create("beta", "Alpha Beta second");
  diagnostics.allow("GET", "/api/collections", 503);
  await page.route(
    "**/api/collections",
    (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
    { times: 1 },
  );
  await search(page, "alpha");
  await expectRows(page, ["alpha", "beta"]);
  await expect(count(page)).toContainText("Document count unavailable");
  await page.waitForTimeout(500);
  expect(reads()).toBe(1);
  await search(page, "beta");
  await expectRows(page, ["beta", "alpha"]);
  await expect(count(page)).toContainText("2 documents");
  expect(reads()).toBe(2);
});

for (const slow of ["text", "exact"]) {
  test(`recheck mismatched search membership when ${slow} reads second`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const create = writer(request, admin, collection);
    const exact = `/api/documents/${collection}/alpha`;
    const text = "/api/search/text";
    const textLast = slow === "text";
    const first = textLast ? "alpha" : "beta";
    const last = textLast ? "beta" : "alpha";
    await create(first, textLast ? "First" : "alpha first");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await expect(count(page)).toContainText("1 documents");
    const reads = countReads(page);
    const held = await holdNext(page, textLast ? "POST" : "GET", textLast ? text : exact);
    const early = page.waitForResponse(
      (r) => new URL(r.url()).pathname === (textLast ? exact : text),
    );
    if (textLast) diagnostics.allow("GET", exact, 404);
    await search(page, "alpha");
    await held.arrived;
    await early;
    if (textLast) await expectRows(page, ["alpha"]);
    const removed = await request.delete(`/api/documents/${collection}/${first}`, {
      headers: admin,
    });
    expect(removed.status()).toBe(200);
    await create(last, textLast ? "alpha second" : "Second");
    await held.answer();
    await expect.poll(reads).toBe(1);
    await expectRows(page, [last]);
    await expect(summary(page)).toContainText("1–1 of 1 retrieved");
    expect(reads()).toBe(1);
  });
}

test("failed membership confirmation warns once and a manual retry recovers", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const create = writer(request, admin, collection);
  const exact = `/api/documents/${collection}/alpha`;
  await create("alpha", "First");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("1 documents");
  const reads = countReads(page);
  const held = await holdNext(page, "POST", "/api/search/text");
  await search(page, "alpha");
  await held.arrived;
  await expectRows(page, ["alpha"]);
  expect((await request.delete(exact, { headers: admin })).status()).toBe(200);
  await create("beta", "alpha second");
  diagnostics.allow("GET", exact, 503);
  await page.route(
    (url) => url.pathname === exact,
    (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
    { times: 1 },
  );
  await held.answer();
  await expect(page.getByText(/Some rows may be out of date/)).toBeVisible();
  await expectRows(page, ["alpha", "beta"]);
  expect(reads()).toBe(2);
  diagnostics.allow("GET", exact, 404);
  await page.getByRole("button", { name: "Retry search" }).click();
  await expectRows(page, ["beta"]);
  await expect(page.getByText(/Some rows may be out of date/)).toHaveCount(0);
  expect(reads()).toBe(2);
});

test("a membership recheck keeps a draft on a row it no longer matches", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const create = writer(request, admin, collection);
  const exact = `/api/documents/${collection}/alpha`;
  await create("alpha", "First");
  await create("gamma", "alpha keeper");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("2 documents");
  const text = await holdNext(page, "POST", "/api/search/text");
  await search(page, "alpha");
  await text.arrived;
  await expectRows(page, ["alpha"]);
  expect((await request.delete(exact, { headers: admin })).status()).toBe(200);
  await create("beta", "alpha second");
  // The excess asks for the count; hold it while a draft is opened.
  const recount = await holdNext(page, "GET", "/api/collections");
  await text.answer();
  await recount.arrived;
  await expect(page.locator(".key-button")).toHaveCount(3);
  await row(page, "gamma").click();
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  await editor.fill('{"title":"Local draft"}');
  // The edited row no longer matches, so the recheck's text read loses it.
  const renamed = await request.patch(`/api/documents/${collection}/gamma`, {
    headers: admin,
    data: { title: "Renamed" },
  });
  expect(renamed.status()).toBe(200);
  diagnostics.allow("GET", exact, 404);
  await recount.answer();
  await expect(row(page, "alpha")).toHaveCount(0);
  await expect(row(page, "gamma")).toHaveCount(1);
  await expect(page.locator(".key-button")).toHaveCount(2);
  await expect(editor).toHaveValue('{"title":"Local draft"}');
  await expect(page.getByText(/Some rows may be out of date/)).toHaveCount(0);
});
