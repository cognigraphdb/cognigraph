import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, inspector, row, search } from "./held-requests.ts";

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
