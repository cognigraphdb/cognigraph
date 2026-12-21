import type { APIRequestContext, Page } from "@playwright/test";
import { expect, test } from "./fixtures.ts";
import { HeldRequest, holdNext, inspector, row, search } from "./held-requests.ts";
import { goOffline, reconnect, setupReconnect } from "./reconnect.ts";

setupReconnect();

// A creation can remain selected outside the table, or its read-back
// can still be in flight when the repeat drops it.
for (const scenario of [
  "rename",
  "delete",
  "reuse",
  "failed read",
  "late creation",
  "late recheck",
  "unchanged",
]) {
  test(`a retained creation after a repeat search: ${scenario}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const prefix = `/api/documents/${collection}/`;
    const delayed = scenario.startsWith("late");
    let held = new HeldRequest();
    if (delayed)
      await page.route(
        (url) => url.pathname.startsWith(prefix),
        (route) => held.run(route),
        { times: 1 },
      );
    await page.getByRole("button", { name: "Create document", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Common gamma");
    const posted = page.waitForResponse(
      (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
    );
    await dialog.getByRole("button", { name: "Create document", exact: true }).click();
    const { _key: key } = await (await posted).json();
    const path = prefix + key;
    if (delayed) {
      await held.arrived;
      await held.commit();
      if (scenario === "late recheck")
        expect(
          (await request.patch(path, { headers: admin, data: { title: "Common changed" } })).ok(),
        ).toBe(true);
    } else await expect(inspector(page)).toContainText("Common gamma");
    await search(page, "common");
    const count = page.locator(".pagination-summary");
    await expect(count).toContainText("of 3 retrieved");
    if (scenario === "late recheck") {
      const second = await holdNext(page, "GET", path);
      await held.answer();
      held = second;
      await held.arrived;
      await held.commit();
    }
    await goOffline(page);
    if (scenario === "delete" || scenario === "reuse") {
      expect((await request.delete(path, { headers: admin })).ok()).toBe(true);
      if (scenario === "reuse")
        expect(
          (
            await request.post("/api/documents", {
              headers: admin,
              data: { collection, _key: key, title: "Replacement" },
            })
          ).ok(),
        ).toBe(true);
      else diagnostics.allow("GET", path, 404);
    } else if (scenario !== "unchanged") {
      expect((await request.patch(path, { headers: admin, data: { title: "Renamed" } })).ok()).toBe(
        true,
      );
    }
    const repeat = page.waitForResponse((r) => r.url().endsWith("/api/search/text"));
    await reconnect(page);
    await repeat;
    await expect(count).toContainText(
      scenario === "unchanged" ? "of 3 retrieved" : "of 2 retrieved",
    );
    if (delayed) {
      await held.answer();
      await expect(inspector(page)).toContainText("Renamed");
    }
    if (scenario === "reuse") {
      await search(page, "alpha");
      await expect(count).toContainText("of 1 retrieved");
    }
    const embed = "/api/documents/embed";
    await page.route("**/api/documents/embed", (route) =>
      route.fulfill({ json: { model: "synthetic" } }),
    );
    const generate = async () => {
      const next = page.waitForRequest((r) => [path, embed].includes(new URL(r.url()).pathname));
      await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
      return next;
    };
    if (scenario === "failed read") {
      diagnostics.allow("GET", path, 503);
      await page.route(
        (url) => url.pathname === path,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      const read = await generate();
      expect(new URL(read.url()).pathname).toBe(path);
      expect((await read.response())?.status()).toBe(503);
      await expect(page.getByText(/could not be loaded/)).toBeVisible();
    }
    if (!delayed && scenario !== "unchanged") {
      expect(new URL((await generate()).url()).pathname).toBe(path);
      if (scenario === "delete") {
        await expect(inspector(page)).not.toContainText("Common gamma");
        return;
      }
    }
    const title =
      scenario === "reuse" ? "Replacement" : scenario === "unchanged" ? "Common gamma" : "Renamed";
    await expect(inspector(page)).toContainText(title);
    const sent = await generate();
    expect(new URL(sent.url()).pathname).toBe(embed);
    expect(sent.postDataJSON().items[0].embedding_text).toContain(title);
  });
}

/** Creates "Common gamma" through the dialog, leaves it selected and finds
 * it with two seeded documents. Returns the path of the new document. */
async function createAndFind(page: Page, collection: string) {
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Common gamma");
  const posted = page.waitForResponse(
    (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
  );
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  const { _key: key } = await (await posted).json();
  await expect(inspector(page)).toContainText("Common gamma");
  await search(page, "common");
  await expect(page.locator(".pagination-summary")).toContainText("of 3 retrieved");
  return `/api/documents/${collection}/${key}`;
}

/** Renames the document while the console is offline, then lets the repeat
 * search answer. */
async function renameOffline(
  page: Page,
  request: APIRequestContext,
  admin: Record<string, string>,
  path: string,
  title: string,
) {
  await goOffline(page);
  expect((await request.patch(path, { headers: admin, data: { title } })).ok()).toBe(true);
  const repeat = page.waitForResponse((r) => r.url().endsWith("/api/search/text"));
  await reconnect(page);
  await repeat;
}

const EMBED = "/api/documents/embed";

/** Presses Generate and returns its first request: a read of the document
 * or the embedding itself. */
async function generate(page: Page, path: string) {
  const next = page.waitForRequest((r) => [path, EMBED].includes(new URL(r.url()).pathname));
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  return next;
}

// A repeat that finds the creation again has read it: nothing is left to
// review, so Generate sends what that repeat showed.
test("a retained creation a later repeat finds again is embedded without another read", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const path = await createAndFind(page, collection);
  const count = page.locator(".pagination-summary");
  await renameOffline(page, request, admin, path, "Renamed");
  await expect(count).toContainText("of 2 retrieved");
  await renameOffline(page, request, admin, path, "Common again");
  await expect(count).toContainText("of 3 retrieved");
  await expect(inspector(page)).toContainText("Common again");

  await page.route(`**${EMBED}`, (route) => route.fulfill({ json: { model: "synthetic" } }));
  const sent = await generate(page, path);
  expect(new URL(sent.url()).pathname).toBe(EMBED);
  expect(sent.postDataJSON().items[0].embedding_text).toContain("Common again");
});

// The read-back of an earlier Generate began before the repeat that dropped
// the creation. Landing afterwards it shows what it read, and the creation
// still has to be read before it is embedded again.
test("an earlier read-back does not settle a retained creation the repeat dropped", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const path = await createAndFind(page, collection);
  await page.route(`**${EMBED}`, (route) => route.fulfill({ json: { model: "synthetic" } }));
  const held = await holdNext(page, "GET", path);
  expect(new URL((await generate(page, path)).url()).pathname).toBe(EMBED);
  await held.arrived;
  await held.commit();

  await renameOffline(page, request, admin, path, "Renamed");
  await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
  const landed = page.waitForResponse((r) => new URL(r.url()).pathname === path);
  await held.answer();
  expect((await (await landed).json()).title).toBe("Common gamma");
  // The first Generate ends with this notice, once its read-back is applied.
  await expect(page.getByText("Embedded through synthetic")).toBeVisible();
  await expect(inspector(page)).toContainText("Common gamma");

  expect(new URL((await generate(page, path)).url()).pathname).toBe(path);
  await expect(inspector(page)).toContainText("Renamed");
  const sent = await generate(page, path);
  expect(new URL(sent.url()).pathname).toBe(EMBED);
  expect(sent.postDataJSON().items[0].embedding_text).toContain("Renamed");
});

// Once a search finds the creation's key deleted, the creation is over. A
// document stored under that key later is an ordinary search hit.
test("a key stored again after its retained creation was found deleted is embedded at once", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const path = await createAndFind(page, collection);
  const key = path.slice(path.lastIndexOf("/") + 1);
  const count = page.locator(".pagination-summary");
  await renameOffline(page, request, admin, path, "Renamed");
  await expect(count).toContainText("of 2 retrieved");
  diagnostics.allow("GET", path, 404);
  expect((await request.delete(path, { headers: admin })).ok()).toBe(true);
  await search(page, key);
  await expect(count).toContainText("0 of 0 retrieved");
  await expect(inspector(page)).toHaveCount(0);

  const stored = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: key, title: "Common again" },
  });
  expect(stored.ok()).toBe(true);
  await search(page, "common");
  await expect(count).toContainText("of 3 retrieved");
  await row(page, key).click();
  await expect(inspector(page)).toContainText("Common again");
  await page.route(`**${EMBED}`, (route) => route.fulfill({ json: { model: "synthetic" } }));
  const sent = await generate(page, path);
  expect(new URL(sent.url()).pathname).toBe(EMBED);
  expect(sent.postDataJSON().items[0].embedding_text).toContain("Common again");
});

// A read made while a later repeat is still out cannot stand for what that
// repeat will show, so the creation stays to be read.
test("a read during a later repeat does not settle a retained creation the repeat dropped", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const path = await createAndFind(page, collection);
  const count = page.locator(".pagination-summary");
  await renameOffline(page, request, admin, path, "Renamed");
  await expect(count).toContainText("of 2 retrieved");
  await page.route(`**${EMBED}`, (route) => route.fulfill({ json: { model: "synthetic" } }));
  await goOffline(page);
  const repeat = await holdNext(page, "POST", "/api/search/text");
  await reconnect(page);
  await repeat.arrived;

  const first = await generate(page, path);
  expect(new URL(first.url()).pathname).toBe(path);
  await first.response();
  await expect(inspector(page)).toContainText("Renamed");
  const second = await generate(page, path);
  expect(new URL(second.url()).pathname).toBe(path);
  await second.response();

  const answered = page.waitForResponse((r) => r.url().endsWith("/api/search/text"));
  await repeat.answer();
  await answered;
  await expect(count).toContainText("of 2 retrieved");
  // With the repeat answered, the next read counts. A further rename shows
  // on screen when that read has been applied.
  expect(
    (await request.patch(path, { headers: admin, data: { title: "Renamed twice" } })).ok(),
  ).toBe(true);
  expect(new URL((await generate(page, path)).url()).pathname).toBe(path);
  await expect(inspector(page)).toContainText("Renamed twice");
  const sent = await generate(page, path);
  expect(new URL(sent.url()).pathname).toBe(EMBED);
  expect(sent.postDataJSON().items[0].embedding_text).toContain("Renamed twice");
});
