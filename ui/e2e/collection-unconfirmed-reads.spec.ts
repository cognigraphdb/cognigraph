import type { APIRequestContext, Page, Route } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import {
  expectRows,
  type HeldRequest,
  holdNext,
  inspector,
  row,
  search,
  startSave,
} from "./held-requests.ts";

// Generate embeds the text on screen. That text must be what the server
// stores: a read that is older than the rows on screen is checked before it is
// shown, and a save whose read-back failed is read again before Generate.

type Admin = Record<string, string>;
const embed = "/api/documents/embed";
const generate = (page: Page) =>
  page.getByRole("button", { name: "Generate embedding", exact: true });

/** Answers every embedding request and keeps the text each one sent. */
async function embeddings(page: Page) {
  const sent: string[] = [];
  await page.route(`**${embed}`, (route) => {
    sent.push(route.request().postDataJSON().items[0].embedding_text);
    return route.fulfill({ json: { model: "test" } });
  });
  return sent;
}

/** Releases the answer and waits until the console has drawn it. */
async function answer(page: Page, held: HeldRequest, method: string) {
  const answered = page.waitForResponse((response) => response.request().method() === method);
  await held.answer();
  await (await answered).finished();
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
}

const unavailable = async (route: Route) => () =>
  route.fulfill({ status: 503, json: { error: "unavailable" } });

const health = (url: URL) => url.pathname === "/health";

async function goOffline(page: Page) {
  await page.route(health, (route) => route.abort("aborted"));
  await page.clock.fastForward(15_500);
  await expect(page.locator(".top-health")).toHaveText("Offline");
}

/** Presses Generate on `key` and holds its read-back after the server answered. */
async function generateHeld(page: Page, collection: string, key: string) {
  await row(page, key).click();
  await expect(inspector(page)).toContainText(`Common ${key}`);
  const held = await holdNext(page, "GET", `/api/documents/${collection}/${key}`);
  await generate(page).click();
  await held.arrived;
  await held.commit();
  return held;
}

for (const view of ["search", "page"] as const) {
  test(`an older read-back landing during a confirmation is checked before Generate: ${view}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    diagnostics.allow("GET", `/api/documents/${collection}/common`, 404);
    for (const _key of ["alpha", "beta"]) {
      const response = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key, title: `Common ${_key}` },
      });
      expect(response.status()).toBe(200);
    }
    await page.clock.install();
    await page.goto(`/collections/${collection}`);
    await login(page);
    await expectRows(page, ["alpha", "beta"]);
    if (view === "search") {
      await search(page, "common");
      await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    }
    const sent = await embeddings(page);
    const backA = await generateHeld(page, collection, "alpha");
    const backB = await generateHeld(page, collection, "beta");
    // Another client renames both while the console is offline.
    for (const key of ["alpha", "beta"]) {
      const renamed = await request.patch(`/api/documents/${collection}/${key}`, {
        headers: admin,
        data: { title: `Common ${key} 2` },
      });
      expect(renamed.status()).toBe(200);
    }
    await goOffline(page);
    const rows =
      view === "search"
        ? await holdNext(page, "POST", "/api/search/text")
        : await holdNext(page, "GET", "/api/documents");
    await page.unroute(health);
    await page.getByRole("button", { name: "Check connection", exact: true }).click();
    await expect(page.locator(".top-health")).toHaveText("Healthy");
    await rows.arrived;
    await rows.commit();
    // The first read-back lands before the rows: it disagrees with them, so
    // the rows wait for a fresh read of alpha. The second lands meanwhile.
    await answer(page, backA, "GET");
    const confirm = await holdNext(page, "GET", `/api/documents/${collection}/alpha`);
    await rows.answer();
    await confirm.arrived;
    await answer(page, backB, "GET");
    await confirm.answer();
    await expect(inspector(page)).toContainText("Common beta 2");
    await row(page, "alpha").click();
    await expect(inspector(page)).toContainText("Common alpha 2");
    await row(page, "beta").click();
    const before = sent.length;
    await generate(page).click();
    await expect.poll(() => sent.length).toBe(before + 1);
    expect(sent.at(-1)).toContain("Common beta 2");
  });
}

/** `collection` holds `0`; a second collection holds `0` too. */
async function open(page: Page, request: APIRequestContext, admin: Admin, collection: string) {
  const second = `${collection}_b`;
  const created = await request.post("/api/collections", {
    headers: admin,
    data: { name: second },
  });
  expect(created.status()).toBe(200);
  for (const [name, title] of [
    [collection, "Original"],
    [second, "Second"],
  ]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection: name, _key: "0", title },
    });
    expect(response.status()).toBe(200);
  }
  await page.goto(`/collections/${second}`);
  await login(page);
  await expect(inspector(page)).toContainText("Second");
  await page.getByRole("link", { name: "Collections", exact: true }).first().click();
  await page.getByRole("link", { name: `Open collection ${collection}`, exact: true }).click();
  await expect(page.getByRole("heading", { name: collection, exact: true })).toBeVisible();
  await expect(inspector(page)).toContainText("Original");
  return second;
}

async function leaveAndReturn(page: Page, second: string, collection: string) {
  await page.evaluate(() => history.go(-2));
  await expect(page.getByRole("heading", { name: second, exact: true })).toBeVisible();
  await page.evaluate(() => history.go(2));
  await expect(page.getByRole("heading", { name: collection, exact: true })).toBeVisible();
  await expect(inspector(page)).toContainText(`"_id": "${collection}/0"`);
}

for (const view of ["browse", "search"] as const) {
  for (const readBack of ["fails", "is still running", "succeeds"] as const) {
    test(`a save answered after a return whose read-back ${readBack}, then Generate: ${view}`, async ({
      page,
      request,
      admin,
      collection,
      diagnostics,
    }) => {
      const path = `/api/documents/${collection}/0`;
      const second = await open(page, request, admin, collection);
      const save = await holdNext(page, "PATCH", path);
      await startSave(page, "Saved");
      await save.arrived;
      await leaveAndReturn(page, second, collection);
      if (view === "search") {
        diagnostics.allow("GET", `/api/documents/${collection}/Original`, 404);
        await search(page, "Original");
        await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
      }
      await expect(inspector(page)).toContainText("Original");
      if (readBack === "fails") {
        // The next read of the document, and of the page, fail once.
        diagnostics.allow("GET", path, 503);
        void (await holdNext(page, "GET", path, unavailable)).answer();
        if (view === "browse") {
          diagnostics.allow("GET", "/api/documents", 503);
          void (await holdNext(page, "GET", "/api/documents", unavailable)).answer();
        }
      }
      // The read-back of the save, held after the server answered.
      const held = readBack === "is still running" ? await holdNext(page, "GET", path) : undefined;
      // And the page read that follows a late save, so the copy on screen is
      // still the one from before the save.
      const list =
        held && view === "browse" ? await holdNext(page, "GET", "/api/documents") : undefined;
      const sent = await embeddings(page);
      await answer(page, save, "PATCH");
      if (held) {
        await held.arrived;
        await held.commit();
        await expect(inspector(page)).toContainText("Original");
        // Generate reads the document again instead of embedding the copy
        // from before the save.
        await generate(page).click();
        await expect(
          page.getByText("Refreshing the document. Review it before generating its embedding."),
        ).toBeVisible();
        await expect(inspector(page)).toContainText("Saved");
        expect(sent).toEqual([]);
        await answer(page, held, "GET");
        if (list) await list.answer();
        await expect(inspector(page)).toContainText("Saved");
      } else if (readBack === "fails") {
        await expect(page.getByText("could not be loaded")).toBeVisible();
        await generate(page).click();
        await expect(
          page.getByText("Refreshing the document. Review it before generating its embedding."),
        ).toBeVisible();
        await expect(inspector(page)).toContainText("Saved");
        expect(sent).toEqual([]);
      } else {
        await expect(inspector(page)).toContainText("Saved");
      }
      await generate(page).click();
      await expect.poll(() => sent.length).toBe(1);
      expect(sent[0]).toContain("Saved");
    });
  }
}
