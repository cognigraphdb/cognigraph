import type { APIRequestContext, Page, Route } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

// A write answered after the console moved to another collection that has a
// document with the same key: the server keeps the write, the new view is
// left alone, and later actions address the collection on screen.

async function seedPair(
  request: APIRequestContext,
  admin: Record<string, string>,
  first: string,
  second: string,
) {
  const created = await request.post("/api/collections", {
    headers: admin,
    data: { name: second },
  });
  expect(created.status()).toBe(200);
  for (const [collection, _key, title] of [
    [first, "k", "First original"],
    [second, "k", "Second original"],
    [second, "other", "Second other"],
  ]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key, title },
    });
    expect(response.status()).toBe(200);
  }
}

/** Holds the browser's view of matching responses until `release()`. The
 * server has already answered when the response is held. */
async function hold(
  page: Page,
  method: string,
  path: (pathname: string) => boolean,
  answer?: (route: Route) => Promise<void>,
) {
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  const held: string[] = [];
  await page.route(
    (url) => path(url.pathname),
    async (route) => {
      if (route.request().method() !== method) return route.fallback();
      held.push(new URL(route.request().url()).pathname);
      if (answer) {
        await gate;
        return answer(route);
      }
      const response = await route.fetch();
      await gate;
      await route.fulfill({ response });
    },
  );
  return { release, held };
}

/** Opens `second`, then `first` through the collection index, so one history
 * jump returns to `second` without leaving the collection route. */
async function openFirstAfterSecond(page: Page, first: string, second: string) {
  await page.goto(`/collections/${second}`);
  await login(page);
  await expect(page.getByRole("heading", { name: second, exact: true })).toBeVisible();
  await page.getByRole("link", { name: "Collections", exact: true }).first().click();
  await page.getByRole("link", { name: `Open collection ${first}`, exact: true }).click();
  await expect(page.getByRole("heading", { name: first, exact: true })).toBeVisible();
  await expect(page.locator(".inspector")).toContainText(`"_id": "${first}/k"`);
}

async function jumpToSecond(page: Page, second: string) {
  await page.evaluate(() => history.go(-2));
  await expect(page.getByRole("heading", { name: second, exact: true })).toBeVisible();
  await expect(page.getByText("1–2 of 2 documents")).toBeVisible();
  await expect(page.locator(".inspector")).toContainText(`"_id": "${second}/k"`);
}

/** The second collection as it was loaded: both rows, its own `k` selected. */
async function expectSecondUntouched(page: Page, first: string, second: string) {
  await expect(page.getByText("1–2 of 2 documents")).toBeVisible();
  await expect(page.getByRole("button", { name: "k", exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "other", exact: true })).toBeVisible();
  const inspector = page.locator(".inspector");
  await expect(inspector).toContainText(`"_id": "${second}/k"`);
  await expect(inspector).toContainText("Second original");
  await expect(inspector).not.toContainText(`"${first}/k"`);
}

test("a save answered after moving to another collection leaves its same-key row alone", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  await seedPair(request, admin, collection, second);
  await openFirstAfterSecond(page, collection, second);
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = JSON.parse(await editor.inputValue());
  const save = await hold(page, "PATCH", (path) => path.startsWith("/api/documents/"));
  await editor.fill(JSON.stringify({ ...draft, title: "First edited" }));
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect.poll(() => save.held).toEqual([`/api/documents/${collection}/k`]);

  await jumpToSecond(page, second);
  save.release();
  await expect(page.getByText(/^Document saved through the API/)).toBeVisible();
  await expectSecondUntouched(page, collection, second);
  await expect(page.getByText(`Document saved through the API in ${collection}`)).toBeVisible();
  const read = async (name: string) =>
    (await request.get(`/api/documents/${name}/k`, { headers: admin })).json();
  expect(await read(collection)).toMatchObject({ title: "First edited" });
  expect(await read(second)).toMatchObject({ title: "Second original" });

  // The next edit on screen addresses the second collection.
  await page.unrouteAll({ behavior: "wait" });
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const next = JSON.parse(await editor.inputValue());
  expect(next._id).toBe(`${second}/k`);
  const patched = page.waitForRequest((r) => r.method() === "PATCH");
  await editor.fill(JSON.stringify({ ...next, title: "Second edited" }));
  await page.getByRole("button", { name: "Save", exact: true }).click();
  expect(new URL((await patched).url()).pathname).toBe(`/api/documents/${second}/k`);
  await expect(editor).toHaveCount(0);
  expect(await read(second)).toMatchObject({ title: "Second edited" });
  expect(await read(collection)).toMatchObject({ title: "First edited" });
});

test("a create answered after moving to another collection neither counts nor selects there", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  await seedPair(request, admin, collection, second);
  await openFirstAfterSecond(page, collection, second);
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Created late");
  const create = await hold(page, "POST", (path) => path === "/api/documents");
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  await expect.poll(() => create.held).toEqual(["/api/documents"]);

  await jumpToSecond(page, second);
  const reads: string[] = [];
  page.on("request", (r) => {
    if (r.method() === "GET") reads.push(new URL(r.url()).pathname);
  });
  create.release();
  await expect(page.getByText(/^Document created through the API/)).toBeVisible();
  await expectSecondUntouched(page, collection, second);
  await expect(page.getByText(`Document created through the API in ${collection}`)).toBeVisible();
  // No read-back of the first collection's document was started for this view.
  expect(reads.filter((path) => path.startsWith(`/api/documents/${collection}/`))).toEqual([]);
  const listed = await request.get(`/api/documents?collection=${collection}&limit=10`, {
    headers: admin,
  });
  const titles = (await listed.json()).results.map((row: { title: string }) => row.title);
  expect(titles.sort()).toEqual(["Created late", "First original"]);
});

test("a delete answered after moving to another collection keeps its same-key row", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  await seedPair(request, admin, collection, second);
  await openFirstAfterSecond(page, collection, second);
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const remove = await hold(page, "DELETE", (path) => path.startsWith("/api/documents/"));
  await dialog.getByRole("button", { name: "Delete document", exact: true }).click();
  await expect.poll(() => remove.held).toEqual([`/api/documents/${collection}/k`]);

  await jumpToSecond(page, second);
  remove.release();
  await expect(page.getByText(/^Document deleted through the API/)).toBeVisible();
  await expectSecondUntouched(page, collection, second);
  await expect(page.getByText(`Document deleted through the API in ${collection}`)).toBeVisible();
  expect((await request.get(`/api/documents/${collection}/k`, { headers: admin })).status()).toBe(
    404,
  );
  expect((await request.get(`/api/documents/${second}/k`, { headers: admin })).status()).toBe(200);
});

test("an embedding answered after moving to another collection does not read back into it", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  await seedPair(request, admin, collection, second);
  await openFirstAfterSecond(page, collection, second);
  // The disposable server has no embedding provider; the embed answer is
  // synthetic. What is checked is the console's read-back after it.
  const embed = await hold(
    page,
    "POST",
    (path) => path === "/api/documents/embed",
    (route) => route.fulfill({ json: { model: "synthetic-test-model" } }),
  );
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await expect.poll(() => embed.held).toEqual(["/api/documents/embed"]);

  await jumpToSecond(page, second);
  const reads: string[] = [];
  page.on("request", (r) => {
    if (r.method() === "GET") reads.push(new URL(r.url()).pathname);
  });
  embed.release();
  await expect(page.getByText(/^Embedded through synthetic-test-model/)).toBeVisible();
  await expectSecondUntouched(page, collection, second);
  await expect(
    page.getByText(`Embedded through synthetic-test-model in ${collection}`),
  ).toBeVisible();
  expect(reads.filter((path) => path.startsWith(`/api/documents/${collection}/`))).toEqual([]);
});

test("a create whose read-back answers after moving to another collection does not select there", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  await seedPair(request, admin, collection, second);
  await openFirstAfterSecond(page, collection, second);
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Read back late");
  const readBack = await hold(page, "GET", (path) =>
    path.startsWith(`/api/documents/${collection}/`),
  );
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  await expect.poll(() => readBack.held.length).toBe(1);

  await jumpToSecond(page, second);
  readBack.release();
  await expect(page.getByText(`Document created through the API in ${collection}`)).toBeVisible();
  await expectSecondUntouched(page, collection, second);
});

test("an embedding whose read-back answers after moving to another collection leaves it alone", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  await seedPair(request, admin, collection, second);
  await openFirstAfterSecond(page, collection, second);
  // Synthetic embed answer, as above; the read-back is the real server's.
  await page.route(
    (url) => url.pathname === "/api/documents/embed",
    (route) => route.fulfill({ json: { model: "synthetic-test-model" } }),
  );
  const readBack = await hold(page, "GET", (path) => path === `/api/documents/${collection}/k`);
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await expect.poll(() => readBack.held).toEqual([`/api/documents/${collection}/k`]);

  await jumpToSecond(page, second);
  readBack.release();
  await expect(
    page.getByText(`Embedded through synthetic-test-model in ${collection}`),
  ).toBeVisible();
  await expectSecondUntouched(page, collection, second);
});
