import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row, search } from "./held-requests.ts";

// A health check that fails once marks the server unreachable until the next
// one. The rows are then read again in place: an open draft stays.

const editor = (page: Page) => page.getByRole("textbox", { name: "Document JSON" });
const health = (url: URL) => url.pathname === "/health";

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

test.beforeEach(async ({ page, request, admin, collection, diagnostics }) => {
  // Every search also looks its text up as a key.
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
});

for (const mode of ["browsing", "searching"] as const) {
  test(`a reconnect keeps the draft while ${mode} and reads the rows again`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    if (mode === "searching") {
      await search(page, "common");
      await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    }
    await row(page, "beta").click();
    const draft = await startDraft(page);
    await goOffline(page);
    await expect(editor(page)).toHaveValue(draft);
    // Another client meanwhile: one new row, and the edited one changes so
    // that the search no longer finds it.
    const added = { collection, _key: "gamma", title: "Common gamma" };
    await request.post("/api/documents", { headers: admin, data: added });
    await request.patch(`/api/documents/${collection}/beta`, {
      headers: admin,
      data: { title: "Renamed" },
    });
    await reconnect(page);
    await expect(row(page, "gamma")).toBeVisible();
    await expect(page.locator(".key-button")).toHaveCount(3);
    await expect(row(page, "beta")).toBeVisible();
    await expect(editor(page)).toHaveValue(draft);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor(page)).toHaveCount(0);
    const stored = await request.get(`/api/documents/${collection}/beta`, { headers: admin });
    expect(await stored.json()).toMatchObject({ title: "Renamed", note: "Draft" });
  });
}

test("another collection or query chosen while unreachable shows none of the old rows", async ({
  page,
}) => {
  await search(page, "common");
  await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
  await goOffline(page);
  await expectRows(page, ["alpha", "beta"]);
  await search(page, "alpha");
  await expectRows(page, []);
  await expect(inspector(page)).toHaveCount(0);
  await reconnect(page);
  await expectRows(page, ["alpha"]);
});

test("a retried search keeps the draft, also when the retry fails", async ({
  page,
  diagnostics,
}) => {
  diagnostics.allow("POST", "/api/search/text", 503);
  let failures = 2;
  await page.route(
    (url) => url.pathname === "/api/search/text",
    (route) =>
      failures-- > 0
        ? route.fulfill({ status: 503, json: { error: "text search unavailable" } })
        : route.fallback(),
  );
  await search(page, "beta");
  const retry = page.getByRole("button", { name: "Retry search", exact: true });
  await expect(retry).toBeVisible();
  const draft = await startDraft(page);
  for (const last of [false, true]) {
    const answered = page.waitForResponse((reply) => reply.url().endsWith("/api/search/text"));
    await retry.click();
    expect((await answered).status()).toBe(last ? 200 : 503);
    await expect(retry).toHaveCount(last ? 0 : 1);
    await expect(editor(page)).toHaveValue(draft);
  }
});

for (const resize of [true, false])
  test(
    resize
      ? "a draft stays tracked after expanding the page and reconnecting"
      : "a draft moved off the current search page can still be saved",
    async ({ page, request, admin, collection }) => {
      for (let i = 0; i < 24; i++)
        expect(
          (
            await request.post("/api/documents", {
              headers: admin,
              data: { collection, _key: `more${i}`, title: "Common text" },
            })
          ).status(),
        ).toBe(200);
      await search(page, "common");
      const summary = page.locator(".pagination-summary");
      await expect(summary).toContainText("of 26 retrieved");
      if (resize) {
        await page.getByRole("button", { name: "Next page", exact: true }).click();
        await expect(summary).toContainText("26–26 of 26 retrieved");
      }
      const key = (await page.locator(".key-button").first().innerText()).trim();
      await row(page, key).click();
      const draft = await startDraft(page);
      if (resize) {
        await page.locator(".pagination .ant-select").click();
        await page.locator(".ant-select-item-option-content", { hasText: /^50$/ }).click();
        await expect(summary).toContainText("1–26 of 26 retrieved");
      }
      await goOffline(page);
      await expect(editor(page)).toHaveValue(draft);
      const path = `/api/documents/${collection}/${key}`;
      expect(
        (await request.patch(path, { headers: admin, data: { title: "Renamed" } })).status(),
      ).toBe(200);
      const returned = page.waitForResponse((r) => r.url().endsWith(path));
      await reconnect(page);
      expect((await returned).status()).toBe(200);
      await expect(row(page, key)).toHaveCount(resize ? 1 : 0);
      await expect(editor(page)).toHaveValue(draft);
      await page.getByRole("button", { name: "Save", exact: true }).click();
      await expect(editor(page)).toHaveCount(0);
      expect(await (await request.get(path, { headers: admin })).json()).toMatchObject({
        title: "Renamed",
        note: "Draft",
      });
    },
  );
test("partial retry replaces the successful text hits", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const exact = `/api/documents/${collection}/common`;
  diagnostics.allow("GET", exact, 503);
  await search(page, "common");
  const summary = page.locator(".pagination-summary");
  await expect(summary).toContainText("of 2 retrieved");
  await goOffline(page);
  const path = `/api/documents/${collection}/beta`;
  expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
  await page.route(
    (url) => url.pathname === exact,
    (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  const answer = page.waitForResponse((r) => r.url().endsWith("/api/search/text"));
  await reconnect(page);
  const hits = (await (await answer).json()).results;
  expect(hits.length).toBe(1);
  await expect(page.getByRole("button", { name: "Retry search", exact: true })).toBeVisible();
  await expectRows(page, ["alpha"]);
  await expect(summary).toContainText("of 1 retrieved");
});

test("a confirmed deletion clears the retained create", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Initial title");
  const posted = page.waitForResponse(
    (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
  );
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  const { _key: key } = await (await posted).json();
  await expect(inspector(page)).toContainText("Initial title");
  await search(page, key);
  await expectRows(page, [key]);
  const draft = await startDraft(page);
  await goOffline(page);
  const path = `/api/documents/${collection}/${key}`;
  diagnostics.allow("GET", path, 503);
  await page.route(
    (url) => url.pathname === path,
    (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
    { times: 1 },
  );
  await reconnect(page);
  await expect(page.getByRole("button", { name: "Retry search", exact: true })).toBeVisible();
  await expect(editor(page)).toHaveValue(draft);
  await goOffline(page);
  diagnostics.allow("GET", path, 404);
  expect((await request.delete(path, { headers: admin })).status()).toBe(200);
  let missing = 0;
  page.on("response", (r) => {
    if (r.url().endsWith(path) && r.status() === 404) missing++;
  });
  await reconnect(page);
  await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
  expect(missing).toBeGreaterThan(0);
  await expect(editor(page)).toHaveCount(0);
  await expect(inspector(page)).toHaveCount(0);
});

test("embedding succeeds before read-back fails", async ({ page, collection, diagnostics }) => {
  const path = `/api/documents/${collection}/alpha`;
  diagnostics.allow("GET", path, 503);
  await page.route(
    (url) => url.pathname === "/api/documents/embed",
    (route) => route.fulfill({ status: 200, json: { model: "synthetic" } }),
  );
  await page.route(
    (url) => url.pathname === path,
    (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  await row(page, "alpha").click();
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await expect(page.getByText("Embedded through synthetic")).toBeVisible();
  await expect(page.getByText(/could not be loaded/)).toBeVisible();
  await expect(inspector(page)).toContainText("Common alpha");
});
test("embed succeeds before deletion", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const path = `/api/documents/${collection}/alpha`;
  diagnostics.allow("GET", path, 404);
  await page.route(
    (url) => url.pathname === "/api/documents/embed",
    async (route) => {
      await request.delete(path, { headers: admin });
      return route.fulfill({ status: 200, json: { model: "synthetic" } });
    },
  );
  await row(page, "alpha").click();
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await expect(
    page.getByText("Embedded through synthetic. Document alpha was deleted afterward."),
  ).toBeVisible();
  await expectRows(page, ["beta"]);
  await expect(inspector(page)).not.toContainText("Common alpha");
});
for (const status of [200, 404, 503])
  test(`a second draft replaces a pending first lookup returning ${status}`, async ({
    diagnostics,
    page,
    request,
    admin,
    collection,
  }) => {
    await search(page, "common");
    await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    await row(page, "alpha").click();
    await startDraft(page);
    await goOffline(page);
    for (const key of ["alpha", "beta"])
      expect(
        (
          await request.patch(`/api/documents/${collection}/${key}`, {
            headers: admin,
            data: { title: "Renamed" },
          })
        ).status(),
      ).toBe(200);
    const path = `/api/documents/${collection}/alpha`;
    if (status !== 200) diagnostics.allow("GET", path, status);
    const held = await holdNext(
      page,
      "GET",
      path,
      status === 503
        ? async (route) => () => route.fulfill({ status, json: { error: "unavailable" } })
        : undefined,
    );
    if (status === 404) expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
    await reconnect(page);
    await held.arrived;
    await row(page, "beta").click();
    const draft = await startDraft(page);
    await expect(editor(page)).toHaveValue(draft);
    await held.answer();
    await expectRows(page, ["beta"]);
    await expect(editor(page)).toHaveValue(draft);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor(page)).toHaveCount(0);
    const stored = await request.get(`/api/documents/${collection}/beta`, { headers: admin });
    expect(await stored.json()).toMatchObject({ title: "Renamed", note: "Draft" });
    const original = await request.get(path, { headers: admin });
    if (status === 404) expect(original.status()).toBe(404);
    else expect((await original.json()).note).toBeUndefined();
  });
