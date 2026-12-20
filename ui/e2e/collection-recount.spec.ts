import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, row, search } from "./held-requests.ts";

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
