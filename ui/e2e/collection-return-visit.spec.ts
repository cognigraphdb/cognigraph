import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import {
  expectRows,
  HeldRequest,
  holdNext,
  inspector,
  row,
  search,
  startSave,
} from "./held-requests.ts";

// A write answered after the console left its collection and came back. The
// returned view read its rows and count again, before or after the write was
// stored, so it reads them once more instead of applying the late answer.

type Admin = Record<string, string>;

/** `collection` holds `0`, which sorts before a created document's key; a
 * second collection holds `0` and `b`. */
async function open(page: Page, request: APIRequestContext, admin: Admin, collection: string) {
  const second = `${collection}_b`;
  const created = await request.post("/api/collections", {
    headers: admin,
    data: { name: second },
  });
  expect(created.status()).toBe(200);
  for (const [name, _key, title] of [
    [collection, "0", "Original"],
    [second, "0", "Second 0"],
    [second, "b", "Second b"],
  ]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection: name, _key, title },
    });
    expect(response.status()).toBe(200);
  }
  await page.goto(`/collections/${second}`);
  await login(page);
  await expect(page.getByText("1–2 of 2 documents")).toBeVisible();
  await openFromIndex(page, collection);
  await expect(page.getByText("1–1 of 1 documents")).toBeVisible();
  await expect(inspector(page)).toContainText("Original");
  return second;
}

async function openFromIndex(page: Page, collection: string) {
  await page.getByRole("link", { name: "Collections", exact: true }).first().click();
  await page.getByRole("link", { name: `Open collection ${collection}`, exact: true }).click();
  await expect(page.getByRole("heading", { name: collection, exact: true })).toBeVisible();
}

/** To the second collection and back without leaving the collection route. */
async function leave(page: Page, second: string) {
  await page.evaluate(() => history.go(-2));
  await expect(page.getByRole("heading", { name: second, exact: true })).toBeVisible();
  await expect(inspector(page)).toContainText(`"_id": "${second}/0"`);
}
async function comeBack(page: Page, collection: string) {
  await page.evaluate(() => history.go(2));
  await expect(page.getByRole("heading", { name: collection, exact: true })).toBeVisible();
  await expect(inspector(page)).toContainText(`"_id": "${collection}/0"`);
}

/** Releases the late answer and waits until the console has drawn it. */
async function answerLate(page: Page, held: HeldRequest, method: string) {
  const answered = page.waitForResponse((response) => response.request().method() === method);
  await held.answer();
  await (await answered).finished();
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
}

async function startCreate(page: Page, title: string) {
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill(title);
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
}

const stored = async (request: APIRequestContext, admin: Admin, collection: string) =>
  (await request.get(`/api/documents/${collection}/0`, { headers: admin })).json();

for (const when of ["before", "after"]) {
  test(`a create stored ${when} the return is counted once`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    const second = await open(page, request, admin, collection);
    const create = await holdNext(page, "POST", "/api/documents");
    await startCreate(page, "Created late");
    await create.arrived;
    if (when === "before") await create.commit();
    await leave(page, second);
    await comeBack(page, collection);
    const count = when === "before" ? 2 : 1;
    await expect(page.getByText(`1–${count} of ${count} documents`)).toBeVisible();

    await answerLate(page, create, "POST");
    await expect(page.getByText("1–2 of 2 documents")).toBeVisible();
    await expect(page.locator(".key-button")).toHaveCount(2);
    await expect(page.getByText(`Document created through the API in ${collection}`)).toBeVisible();
    // The selection of this visit stays.
    await expect(inspector(page)).toContainText(`"_id": "${collection}/0"`);
  });
}

test("the late answer of an older save does not hide a newer save", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = await open(page, request, admin, collection);
  const save = await holdNext(page, "PATCH", `/api/documents/${collection}/0`);
  await startSave(page, "Old save");
  await save.commit();
  await leave(page, second);
  await comeBack(page, collection);
  await expect(inspector(page)).toContainText("Old save");
  await startSave(page, "New save");
  await expect(inspector(page)).toContainText("New save");
  await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveCount(0);

  await answerLate(page, save, "PATCH");
  await expect(inspector(page)).toContainText("New save");
  await expect(page.getByText("Old save")).toHaveCount(0);
  expect(await stored(request, admin, collection)).toMatchObject({ title: "New save" });
});

for (const when of ["during the read-back", "after another return"]) {
  test(`a read-back does not hide a save made ${when}`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    const second = await open(page, request, admin, collection);
    const save = await holdNext(page, "PATCH", `/api/documents/${collection}/0`);
    await startSave(page, "Old save");
    await save.commit();
    await leave(page, second);
    await comeBack(page, collection);
    // The late answer makes this visit read the document; that read is kept back.
    const readBack = await holdNext(page, "GET", `/api/documents/${collection}/0`);
    await save.answer();
    await readBack.commit();
    if (when === "after another return") {
      await leave(page, second);
      await comeBack(page, collection);
    }
    await startSave(page, "New save");
    await expect(inspector(page)).toContainText("New save");
    await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveCount(0);

    await answerLate(page, readBack, "GET");
    await expect(inspector(page)).toContainText("New save");
    await expect(page.getByText("Old save")).toHaveCount(0);
  });
}

test("a save answered after an earlier visit's later-stored one shows what is stored", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = await open(page, request, admin, collection);
  const path = `/api/documents/${collection}/0`;
  const earlier = await holdNext(page, "PATCH", path);
  await startSave(page, "Begun first");
  await earlier.arrived;
  await leave(page, second);
  await comeBack(page, collection);
  const current = await holdNext(page, "PATCH", path);
  await startSave(page, "Begun second");
  await current.commit();
  await answerLate(page, earlier, "PATCH");
  expect(await stored(request, admin, collection)).toMatchObject({ title: "Begun first" });

  await answerLate(page, current, "PATCH");
  await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveCount(0);
  await expect(inspector(page)).toContainText("Begun first");
  await expect(page.getByText("Begun second")).toHaveCount(0);
});

for (const route of ["collection", "index"]) {
  test(`a save stored after a return through the ${route} page shows, and an open draft stays`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    const second = await open(page, request, admin, collection);
    const save = await holdNext(page, "PATCH", `/api/documents/${collection}/0`);
    await startSave(page, "Saved late");
    await save.arrived;
    if (route === "collection") {
      await leave(page, second);
      await comeBack(page, collection);
    } else {
      await openFromIndex(page, collection);
    }
    await expect(inspector(page)).toContainText("Original");
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const draft = JSON.stringify({ ...JSON.parse(await editor.inputValue()), note: "draft" });
    await editor.fill(draft);

    await answerLate(page, save, "PATCH");
    await expect(editor).toHaveValue(draft);
    await page.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(inspector(page)).toContainText("Saved late");
    await expect(page.getByText("1–1 of 1 documents")).toBeVisible();
    expect(await stored(request, admin, collection)).toMatchObject({ title: "Saved late" });
  });
}

test("an embedding stored after the return shows its read-back", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = await open(page, request, admin, collection);
  // No provider on the disposable server: the answer is synthetic and the
  // change it stands for is made through the API, so the read-back is real.
  const embed = await holdNext(page, "POST", "/api/documents/embed", async (route) => {
    const patched = await request.patch(`/api/documents/${collection}/0`, {
      headers: admin,
      data: { title: "Embedded late" },
    });
    expect(patched.status()).toBe(200);
    return () => route.fulfill({ json: { model: "synthetic-test-model" } });
  });
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await embed.arrived;
  await leave(page, second);
  await comeBack(page, collection);
  await expect(inspector(page)).toContainText("Original");

  await answerLate(page, embed, "POST");
  await expect(inspector(page)).toContainText("Embedded late");
});

function deletePaths(page: Page) {
  const paths: string[] = [];
  page.on("request", (request) => {
    if (request.method() === "DELETE") paths.push(new URL(request.url()).pathname);
  });
  return paths;
}

test("a delete stored after the return removes its row and invalidates a second confirmation", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const deletes = deletePaths(page);
  diagnostics.allow("GET", `/api/documents/${collection}/0`, 404);
  const kept = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "z", title: "Same title" },
  });
  expect(kept.status()).toBe(200);
  const second = `${collection}_b`;
  for (const _key of ["0", "b"]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection: second, _key, title: _key },
    });
    expect(response.status()).toBe(200);
  }
  await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "0", title: "Same title" },
  });
  await page.goto(`/collections/${second}`);
  await login(page);
  await openFromIndex(page, collection);
  await row(page, "0").click();
  const remove = await holdNext(page, "DELETE", `/api/documents/${collection}/0`);
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Delete document", exact: true })
    .click();
  await remove.arrived;
  await leave(page, second);
  await comeBack(page, collection);
  await expect(page.getByText("1–2 of 2 documents")).toBeVisible();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(page.getByRole("dialog")).toContainText("Same title");

  await answerLate(page, remove, "DELETE");
  await expectRows(page, ["z"]);
  await expect(page.getByText("1–1 of 1 documents")).toBeVisible();
  await expect(inspector(page)).toContainText(`"${collection}/z"`);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  expect(deletes).toEqual([`/api/documents/${collection}/0`]);
  expect((await request.get(`/api/documents/${collection}/z`, { headers: admin })).status()).toBe(
    200,
  );
  await page.reload();
  await expectRows(page, ["z"]);
});

test("a delayed create read leaves an open delete confirmation on its own document", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const deletes = deletePaths(page);
  await open(page, request, admin, collection);
  const read = new HeldRequest();
  const prefix = `/api/documents/${collection}/`;
  await page.route(
    (url) => url.pathname.startsWith(prefix),
    (route) => read.run(route),
    { times: 1 },
  );
  const posted = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/documents") && response.request().method() === "POST",
  );
  await startCreate(page, "Original");
  const { _key: key } = await (await posted).json();
  await read.arrived;
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await expect(page.getByRole("dialog")).toContainText("Original");
  await read.answer();
  await expectRows(page, ["0", key]);
  // The selection did not move to the new document of the same title.
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText(`${collection}/0`);
  expect(deletes).toEqual([]);
  await dialog.getByRole("button", { name: "Delete document" }).click();
  await expect(dialog).toHaveCount(0);
  expect(deletes).toEqual([`${prefix}0`]);
  expect((await request.get(prefix + key, { headers: admin })).status()).toBe(200);
  await page.reload();
  await expectRows(page, [key]);
});

test("a save stored after a search of the returned view shows in its hits", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = await open(page, request, admin, collection);
  const save = await holdNext(page, "PATCH", `/api/documents/${collection}/0`);
  await startSave(page, "Saved late");
  await save.arrived;
  await leave(page, second);
  await comeBack(page, collection);
  await search(page, "0");
  await expect(page.locator(".pagination-summary")).toHaveText("1–1 of 1 retrieved");
  await expect(inspector(page)).toContainText("Original");

  await answerLate(page, save, "PATCH");
  await expect(inspector(page)).toContainText("Saved late");
  await expect(page.getByText("Original")).toHaveCount(0);
});
