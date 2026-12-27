import type { APIRequestContext, Page, Route } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row, search } from "./held-requests.ts";

// What the server last said about a document decides whether its row stays:
// a refusal that found it missing, an exact read that missed it, a read-back
// after a deletion. A later confirmed version outranks an older miss; a failed
// read confirms nothing in either direction.

const embed = "/api/documents/embed";
const generate = (page: Page) =>
  page.getByRole("button", { name: "Generate embedding", exact: true });
const editor = (page: Page) => page.getByRole("textbox", { name: "Document JSON" });
const summary = (page: Page) => page.locator(".pagination-summary");
const count = (page: Page) => page.getByText(/JSON collection/);
const health = (url: URL) => url.pathname === "/health";
const gone = async (route: Route) => () =>
  route.fulfill({ status: 404, json: { error: "Document not found" } });

function alphaIn(
  request: APIRequestContext,
  headers: Record<string, string>,
  collection: string,
  created_at?: string,
) {
  const path = `/api/documents/${collection}/alpha`;
  return {
    path,
    async create(title: string) {
      const response = await request.post("/api/documents", {
        headers,
        data: { collection, _key: "alpha", title, created_at },
      });
      expect(response.status()).toBe(200);
    },
    async remove() {
      expect((await request.delete(path, { headers })).status()).toBe(200);
    },
    read: () => request.get(path, { headers }),
  };
}

/** Every read of `path` answers 503 until the returned function is called. */
async function unavailable(page: Page, path: string) {
  const handler = (route: Route) => route.fulfill({ status: 503, json: { error: "unavailable" } });
  await page.route(`**${path}`, handler);
  return () => page.unroute(`**${path}`, handler);
}

async function startDraft(page: Page) {
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const draft = JSON.stringify({ ...JSON.parse(await editor(page).inputValue()), note: "Draft" });
  await editor(page).fill(draft);
  return draft;
}

async function goOffline(page: Page) {
  await page.route(health, (route) => route.abort("aborted"));
  await page.clock.fastForward(15_500);
  await expect(page.locator(".top-health")).toHaveText("Offline");
}

async function reconnect(page: Page) {
  await page.unroute(health);
  await page.getByRole("button", { name: "Check connection", exact: true }).click();
  await expect(page.locator(".top-health")).toHaveText("Healthy");
}

/** Presses Generate twice on alpha: the second time from a reopened inspector. */
async function generateTwice(page: Page) {
  const first = await holdNext(page, "POST", embed, gone);
  await generate(page).click();
  await first.arrived;
  await page.getByRole("button", { name: "Close inspector", exact: true }).click();
  await row(page, "alpha").click();
  const second = await holdNext(page, "POST", embed, gone);
  await generate(page).click();
  await second.arrived;
  return [first, second] as const;
}

for (const view of ["search", "browse"] as const)
  for (const second of ["during", "after"] as const)
    test(`two refused embeddings with unavailable reads remove the row, second refusal ${second} the first refresh: ${view}`, async ({
      page,
      request,
      admin,
      collection,
      diagnostics,
    }) => {
      const alpha = alphaIn(request, admin, collection);
      await alpha.create("First title");
      await page.goto(`/collections/${collection}`);
      await login(page);
      await row(page, "alpha").click();
      if (view === "search") {
        await search(page, "alpha");
        await expect(summary(page)).toContainText("1–1 of 1 retrieved");
      }
      diagnostics.allow("POST", embed, 404);
      diagnostics.allow("GET", alpha.path, 503);
      const [first, late] = await generateTwice(page);
      await alpha.remove();
      const restore = await unavailable(page, alpha.path);
      const refresh = await holdNext(
        page,
        "GET",
        alpha.path,
        async (route) => () => route.fulfill({ status: 503, json: { error: "unavailable" } }),
      );
      // Watched from before the answer that raises it: a notice closes by itself.
      const notice = expect(page.getByText(/No embedding was stored/).first()).toBeVisible();
      await first.answer();
      await refresh.arrived;
      if (second === "during") {
        await late.answer();
        await refresh.answer();
      } else {
        await refresh.answer();
        await expectRows(page, []);
        await late.answer();
      }
      await notice;
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
      if (view === "search") await expect(summary(page)).toContainText("0 of 0 retrieved");
      await expect(count(page)).toContainText("0 documents");
      await restore();
      expect((await alpha.read()).status()).toBe(404);
    });

for (const write of ["save", "delete"] as const)
  test(`a ${write} acknowledged between two refusals takes precedence`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const alpha = alphaIn(request, admin, collection);
    await alpha.create("First title");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    await search(page, "alpha");
    await expect(summary(page)).toContainText("1–1 of 1 retrieved");
    diagnostics.allow("POST", embed, 404);
    diagnostics.allow("GET", alpha.path, 503);
    const [first, late] = await generateTwice(page);
    // The first refusal finds the document gone; its refresh then finds a
    // recreation, which the operator saves or deletes.
    await alpha.remove();
    await alpha.create("Second title");
    await first.answer();
    await expect(inspector(page)).toContainText("Second title");
    if (write === "save") {
      await page.getByRole("button", { name: "Edit", exact: true }).click();
      const draft = JSON.parse(await editor(page).inputValue());
      await editor(page).fill(JSON.stringify({ ...draft, title: "Saved title" }));
      await page.getByRole("button", { name: "Save", exact: true }).click();
      await expect(editor(page)).toHaveCount(0);
      await expect(inspector(page)).toContainText("Saved title");
    } else {
      await page.getByRole("button", { name: "Delete", exact: true }).click();
      await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
      await expectRows(page, []);
    }
    // The second refusal was decided before the recreation; its reads fail.
    const restore = await unavailable(page, alpha.path);
    const refreshed = page.waitForResponse(
      (r) => r.url().endsWith(alpha.path) && r.status() === 503,
    );
    await late.answer();
    await refreshed;
    if (write === "save") {
      await expectRows(page, ["alpha"]);
      await expect(inspector(page)).toContainText("Saved title");
      await expect(summary(page)).toContainText("1–1 of 1 retrieved");
    } else {
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
    }
    await restore();
    const stored = await alpha.read();
    if (write === "save") expect((await stored.json()).title).toBe("Saved title");
    else expect(stored.status()).toBe(404);
  });

test("a save answered between two refusals keeps the row when every read fails", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const alpha = alphaIn(request, admin, collection);
  await alpha.create("First title");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "alpha").click();
  await search(page, "alpha");
  await expect(summary(page)).toContainText("1–1 of 1 retrieved");
  diagnostics.allow("POST", embed, 404);
  diagnostics.allow("GET", alpha.path, 503);
  const [first, late] = await generateTwice(page);
  // Both refusals were decided before the save, which the server stores
  // while its answer is still on the way.
  const patch = await holdNext(page, "PATCH", alpha.path);
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const draft = JSON.parse(await editor(page).inputValue());
  await editor(page).fill(JSON.stringify({ ...draft, title: "Saved title" }));
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await patch.commit();
  const restore = await unavailable(page, alpha.path);
  const refresh = await holdNext(
    page,
    "GET",
    alpha.path,
    async (route) => () => route.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  await first.answer();
  await refresh.arrived;
  // The save is answered after the first refusal, so only a read could say
  // which version is stored; that read fails too.
  const reread = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await patch.answer();
  await reread;
  // The save overtook the first refresh, which reads again.
  const recheck = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await refresh.answer();
  await recheck;
  const refreshed = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await late.answer();
  await refreshed;
  await expect(generate(page)).toBeEnabled();
  await expectRows(page, ["alpha"]);
  await expect(inspector(page)).toHaveCount(1);
  await restore();
  await generate(page).click();
  await expect(inspector(page)).toContainText("Saved title");
  expect((await (await alpha.read()).json()).title).toBe("Saved title");
});

test("a deletion answered after leaving agrees with a refusal when every read fails", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const alpha = alphaIn(request, admin, collection);
  await alpha.create("First title");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "alpha").click();
  const deletion = await holdNext(page, "DELETE", alpha.path);
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
  await deletion.arrived;
  await page.keyboard.press("Escape");
  await page.locator(".breadcrumb").getByRole("link", { name: "Collections", exact: true }).click();
  await expect(inspector(page)).toHaveCount(0);
  await page.goBack();
  await row(page, "alpha").click();
  await expect(inspector(page)).toContainText("First title");
  // The next visit asks for an embedding while the deletion is out.
  diagnostics.allow("POST", embed, 404);
  diagnostics.allow("GET", alpha.path, 503);
  diagnostics.allow("GET", "/api/documents", 503);
  const post = await holdNext(page, "POST", embed, gone);
  await generate(page).click();
  await post.arrived;
  await deletion.commit();
  const restore = await unavailable(page, alpha.path);
  const listing = (url: URL) => url.pathname === "/api/documents";
  const pageDown = (route: Route) =>
    route.request().method() === "GET"
      ? route.fulfill({ status: 503, json: { error: "unavailable" } })
      : route.fallback();
  await page.route(listing, pageDown);
  const reread = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await deletion.answer();
  await reread;
  const refreshed = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await post.answer();
  await refreshed;
  await expectRows(page, []);
  await expect(inspector(page)).toHaveCount(0);
  await restore();
  await page.unroute(listing, pageDown);
  expect((await alpha.read()).status()).toBe(404);
});

// A reconnect repeats the search; its exact read is taken after a deletion.
// The document is recreated, and a later read shows the replacement, before
// that older miss is delivered.
for (const [variant, editing] of [
  ["confirmed replacement", true],
  ["confirmed replacement", false],
  ["unconfirmed replacement", true],
  ["unconfirmed replacement", false],
  ["replacement deleted again", true],
  ["no read of the replacement", true],
] as const)
  test(`a late exact miss and a ${variant}${editing ? " with an open draft" : ""}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const alpha = alphaIn(request, admin, collection);
    await alpha.create("First title");
    await page.clock.install();
    await page.goto(`/collections/${collection}`);
    await login(page);
    await search(page, "alpha");
    await expect(summary(page)).toContainText("1–1 of 1 retrieved");
    await expect(inspector(page)).toContainText("First title");
    diagnostics.allow("GET", alpha.path, 404);
    await goOffline(page);
    await alpha.remove();
    const exact = await holdNext(page, "GET", alpha.path);
    await reconnect(page);
    await exact.arrived;
    await exact.commit();
    await alpha.create("Second title");
    const readBack = variant !== "no read of the replacement";
    if (readBack) {
      // The embedding request carries the deleted version: the server refuses
      // it and the console reads the replacement.
      diagnostics.allow("POST", embed, 409);
      await page.route(
        `**${embed}`,
        (route) =>
          route.fulfill({ status: 409, json: { error: "Document changed after it was read" } }),
        { times: 1 },
      );
      await generate(page).click();
      await expect(inspector(page)).toContainText("Second title");
    }
    const draft = editing ? await startDraft(page) : undefined;
    let restore: (() => Promise<void>) | undefined;
    if (variant === "unconfirmed replacement") {
      diagnostics.allow("GET", alpha.path, 503);
      restore = await unavailable(page, alpha.path);
    }
    if (variant === "replacement deleted again") await alpha.remove();
    const miss = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 404);
    await exact.answer();
    await miss;
    const kept =
      variant === "confirmed replacement" || (variant === "unconfirmed replacement" && editing);
    if (kept) {
      await expectRows(page, ["alpha"]);
      await expect(summary(page)).toContainText("1–1 of 1 retrieved");
      if (draft) await expect(editor(page)).toHaveValue(draft);
      else await expect(inspector(page)).toContainText("Second title");
    } else {
      await expectRows(page, []);
      await expect(summary(page)).toContainText("0 of 0 retrieved");
      await expect(inspector(page)).toHaveCount(0);
    }
    if (variant === "confirmed replacement") await expect(count(page)).toContainText("1 document");
    await restore?.();
    if (draft && kept) {
      await page.getByRole("button", { name: "Save", exact: true }).click();
      await expect(editor(page)).toHaveCount(0);
      expect(await (await alpha.read()).json()).toMatchObject({
        title: "Second title",
        note: "Draft",
      });
    }
  });

// A conflict says a version not read yet is stored, and its refresh fails.
// The older exact miss then disagrees with it: neither closes the editor.
test("a late exact miss after a conflict whose refresh fails keeps the open draft", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const alpha = alphaIn(request, admin, collection);
  await alpha.create("First title");
  await page.clock.install();
  await page.goto(`/collections/${collection}`);
  await login(page);
  await search(page, "alpha");
  await expect(summary(page)).toContainText("1–1 of 1 retrieved");
  diagnostics.allow("GET", alpha.path, 404);
  diagnostics.allow("GET", alpha.path, 503);
  diagnostics.allow("POST", embed, 409);
  await goOffline(page);
  await alpha.remove();
  const exact = await holdNext(page, "GET", alpha.path);
  await reconnect(page);
  await exact.arrived;
  await exact.commit();
  await alpha.create("Second title");
  const restore = await unavailable(page, alpha.path);
  await page.route(
    `**${embed}`,
    (route) =>
      route.fulfill({ status: 409, json: { error: "Document changed after it was read" } }),
    { times: 1 },
  );
  const refreshed = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await generate(page).click();
  await refreshed;
  const draft = await startDraft(page);
  const confirmed = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === 503);
  await exact.answer();
  await confirmed;
  await expectRows(page, ["alpha"]);
  await expect(editor(page)).toHaveValue(draft);
  await restore();
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  // The version on screen was never confirmed: Generate reads it first.
  await generate(page).click();
  await expect(
    page.getByText("Refreshing the document. Review it before generating its embedding."),
  ).toBeVisible();
  await expect(inspector(page)).toContainText("Second title");
});

// The read-back of a successful embedding is taken after a deletion. The key
// is recreated with the same creation time and shown before that 404 arrives;
// the recheck that follows fails.
for (const view of ["search", "browse"] as const)
  for (const editing of [false, true])
    test(`a reused creation time and a failed recheck keep the replacement${editing ? " and its draft" : ""}: ${view}`, async ({
      page,
      request,
      admin,
      collection,
      diagnostics,
    }) => {
      const alpha = alphaIn(request, admin, collection, "2025-01-02T03:04:05Z");
      await alpha.create("First title");
      await page.clock.install();
      await page.goto(`/collections/${collection}`);
      await login(page);
      await row(page, "alpha").click();
      const sent: string[] = [];
      await page.route(`**${embed}`, (route) => {
        sent.push(route.request().postDataJSON().items[0].embedding_text);
        return route.fulfill({ json: { model: "test" } });
      });
      diagnostics.allow("GET", alpha.path, 404);
      diagnostics.allow("GET", alpha.path, 503);
      const held = await holdNext(page, "GET", alpha.path);
      await generate(page).click();
      await held.arrived;
      await alpha.remove();
      await held.commit();
      await alpha.create("Second title");
      if (view === "search") {
        await search(page, "alpha");
        await expect(summary(page)).toContainText("1–1 of 1 retrieved");
      } else {
        await goOffline(page);
        await reconnect(page);
      }
      await expect(inspector(page)).toContainText("Second title");
      const draft = editing ? await startDraft(page) : undefined;
      await page.route(
        `**${alpha.path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      await held.answer();
      await expect(page.getByText("Embedded through test")).toBeVisible();
      await expect(page.getByText(/deleted afterward/)).toHaveCount(0);
      await expect(page.getByText(/Could not confirm the current version of alpha/)).toBeVisible();
      await expectRows(page, ["alpha"]);
      await expect(count(page)).toContainText("1 document");
      if (view === "search") await expect(summary(page)).toContainText("1–1 of 1 retrieved");
      if (draft) {
        await expect(editor(page)).toHaveValue(draft);
        await page.getByRole("button", { name: "Cancel", exact: true }).click();
      }
      await expect(inspector(page)).toContainText("Second title");
      // The version on screen is unconfirmed: Generate reads it first.
      await generate(page).click();
      await expect(
        page.getByText("Refreshing the document. Review it before generating its embedding."),
      ).toBeVisible();
      expect(sent).toHaveLength(1);
      await generate(page).click();
      await expect.poll(() => sent.length).toBe(2);
      expect(sent[1]).toContain("Second title");
      expect((await (await alpha.read()).json()).title).toBe("Second title");
    });
