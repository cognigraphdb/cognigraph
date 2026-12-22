import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows } from "./held-requests.ts";

// A health check that fails once marks the server unreachable until the next
// one. The rows are then read again in place: an open draft stays.

export const editor = (page: Page) => page.getByRole("textbox", { name: "Document JSON" });
const health = (url: URL) => url.pathname === "/health";

export async function startDraft(page: Page) {
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const draft = JSON.stringify({ ...JSON.parse(await editor(page).inputValue()), note: "Draft" });
  await editor(page).fill(draft);
  return draft;
}

export async function goOffline(page: Page) {
  await page.route(health, (route) => route.abort("aborted"));
  await page.clock.fastForward(15_500);
  await expect(page.locator(".top-health")).toHaveText("Offline");
}

export async function reconnect(page: Page) {
  await page.unroute(health);
  await page.getByRole("button", { name: "Check connection", exact: true }).click();
  await expect(page.locator(".top-health")).toHaveText("Healthy");
}

export function setupReconnect() {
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
}
