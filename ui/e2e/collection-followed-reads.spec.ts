import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { holdNext, inspector, row, search } from "./held-requests.ts";

// A refresh looks for the document in the inspector on the neighbouring pages
// and by its key. Those reads serve the inspector: when one fails, the page
// that was read is shown. What they find is the version to keep.

const key = (index: number) => `row-${String(index).padStart(3, "0")}`;

async function seed(
  request: APIRequestContext,
  admin: Record<string, string>,
  collection: string,
  count: number,
) {
  for (let start = 0; start < count; start += 20) {
    await Promise.all(
      Array.from({ length: Math.min(20, count - start) }, async (_, offset) => {
        const _key = key(start + offset);
        const data = { collection, _key, title: _key };
        const response = await request.post("/api/documents", { headers: admin, data });
        expect(response.status()).toBe(200);
      }),
    );
  }
}

/** Answers every read of this path with 503, for one page if given. */
async function failReads(page: Page, path: string, offset?: string) {
  await page.route(
    (url) =>
      url.pathname === path && (offset === undefined || url.searchParams.get("offset") === offset),
    (route) =>
      route.request().method() === "GET"
        ? route.fulfill({ status: 503, json: { error: "unavailable" } })
        : route.fallback(),
  );
}

for (const failing of ["the neighbouring page", "the neighbouring page and the document"]) {
  for (const editing of [true, false]) {
    test(`the page that was read is shown when ${failing} cannot be, ${editing ? "with a draft" : "with a chosen row"}`, async ({
      page,
      request,
      admin,
      collection,
      diagnostics,
    }) => {
      await seed(request, admin, collection, 60);
      await page.goto(`/collections/${collection}`);
      await login(page);
      await row(page, key(0)).click();
      const deletion = await holdNext(page, "DELETE", `/api/documents/${collection}/${key(0)}`);
      await page.getByRole("button", { name: "Delete", exact: true }).click();
      await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
      await deletion.arrived;
      await page.keyboard.press("Escape");
      await page.getByRole("button", { name: "Next page", exact: true }).click();
      await row(page, key(25)).click();
      const editor = page.getByRole("textbox", { name: "Document JSON" });
      const draft = JSON.stringify({ title: "Unsaved" });
      if (editing) {
        await page.getByRole("button", { name: "Edit", exact: true }).click();
        await editor.fill(draft);
      }
      diagnostics.allow("GET", "/api/documents", 503);
      await failReads(page, "/api/documents", "0");
      if (failing.endsWith("document")) {
        const path = `/api/documents/${collection}/${key(25)}`;
        diagnostics.allow("GET", path, 503);
        await failReads(page, path);
      }
      await deletion.answer();

      await expect(page.locator(".pagination-summary")).toHaveText("26–50 of 59 documents");
      await expect(page.locator(".key-button")).toHaveText(
        Array.from({ length: 25 }, (_, offset) => key(26 + offset)),
      );
      await expect(page.getByRole("button", { name: "Retry collection" })).toHaveCount(0);
      await expect(inspector(page).locator(".key-block strong")).toHaveText(key(25));
      if (editing) await expect(editor).toHaveValue(draft);
    });
  }
}

for (const way of ["a refresh", "a search"]) {
  test(`navigation keeps the newer version of a created document that ${way} read`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    await seed(request, admin, collection, 60);
    await page.clock.install();
    await page.goto(`/collections/${collection}`);
    await login(page);
    // A generated key sorts before these rows: page 3 is two pages away.
    for (const current of ["2", "3"]) {
      await page.getByRole("button", { name: "Next page", exact: true }).click();
      await expect(page.locator(".current-page")).toHaveText(current);
    }
    await page.getByRole("button", { name: "Create document", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Title" }).fill("Version one");
    await dialog.getByRole("button", { name: "Create document", exact: true }).click();
    const shown = inspector(page);
    await expect(shown).toContainText("Version one");
    const created = (await shown.locator(".key-block strong").textContent()) as string;
    await expect(page.locator(".pagination-summary")).toHaveText("51–61 of 61 documents");
    await expect(row(page, created)).toHaveCount(0);
    const changed = await request.patch(`/api/documents/${collection}/${created}`, {
      headers: admin,
      data: { title: "Version two" },
    });
    expect(changed.status()).toBe(200);

    if (way === "a refresh") {
      // The first read after the server was unreachable reads the page again.
      const health = (url: URL) => url.pathname === "/health";
      await page.route(health, (route) => route.abort("aborted"));
      await page.clock.fastForward(15_500);
      await expect(page.locator(".top-health")).toHaveText("Offline");
      await page.unroute(health);
      await page.getByRole("button", { name: "Check connection", exact: true }).click();
      await expect(shown).toContainText("Version two");
      await page.getByRole("button", { name: "Previous page", exact: true }).click();
    } else {
      await search(page, created);
      await expect(shown).toContainText("Version two");
      await search(page, "");
      // The search went back to the first page, which has the document.
      await page.getByRole("button", { name: "Next page", exact: true }).click();
    }
    await expect(page.locator(".pagination-summary")).toHaveText("26–50 of 61 documents");
    await expect(shown.locator(".key-block strong")).toHaveText(created);
    await expect(shown).toContainText("Version two");
    await expect(shown).not.toContainText("Version one");
  });
}
