import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

// A search shows the exact-key document before its text search answers. A
// save, embedding or deletion acknowledged in that interval must not be
// undone on screen when the text result, read before the write, arrives.

async function seed(request: APIRequestContext, admin: Record<string, string>, collection: string) {
  for (const [_key, title] of [
    ["nebula", "Nebula original"],
    ["other", "Mentions nebula"],
  ]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key, title },
    });
    expect(response.status()).toBe(200);
  }
}

/** Searches for the key with the text search answer held; returns its release. */
async function searchWithTextHeld(page: Page, collection: string) {
  let release: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  let held = false;
  await page.route(
    (url) => url.pathname === "/api/search/text",
    async (route) => {
      const response = await route.fetch();
      held = true;
      await gate;
      await route.fulfill({ response });
    },
  );
  await page.goto(`/collections/${collection}`);
  await login(page);
  await page.getByRole("textbox", { name: "Search documents" }).fill("nebula");
  await expect(page.locator(".inspector")).toContainText("Nebula original");
  await expect.poll(() => held).toBe(true);
  const answered = page.waitForResponse((r) => new URL(r.url()).pathname === "/api/search/text");
  return async () => {
    release();
    await answered;
    // The text hit appears once the full result is shown.
    await expect(page.locator(".key-button", { hasText: /^other$/ })).toBeVisible();
  };
}

const inspector = (page: Page) => page.locator(".inspector");

test("a save during the text search stays saved when the text result arrives", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection);
  const finish = await searchWithTextHeld(page, collection);
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = JSON.parse(await editor.inputValue());
  await editor.fill(JSON.stringify({ ...draft, title: "Nebula saved" }));
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(editor).toHaveCount(0);
  await expect(inspector(page)).toContainText("Nebula saved");

  await finish();
  await expect(inspector(page)).toContainText("Nebula saved");
  await expect(inspector(page)).not.toContainText("Nebula original");
  const stored = await request.get(`/api/documents/${collection}/nebula`, { headers: admin });
  expect(await stored.json()).toMatchObject({ title: "Nebula saved" });
});

test("an embedding during the text search keeps its read-back when the text result arrives", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection);
  const finish = await searchWithTextHeld(page, collection);
  // No provider on the disposable server: the embed answer is synthetic and
  // the stored change it stands for is made through the API, so the real
  // read-back returns a newer version than the held text result.
  await page.route(
    (url) => url.pathname === "/api/documents/embed",
    async (route) => {
      const patched = await request.patch(`/api/documents/${collection}/nebula`, {
        headers: admin,
        data: { title: "Nebula embedded" },
      });
      expect(patched.status()).toBe(200);
      await route.fulfill({ json: { model: "synthetic-test-model" } });
    },
  );
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await expect(page.getByText("Embedded through synthetic-test-model")).toBeVisible();
  await expect(inspector(page)).toContainText("Nebula embedded");

  await finish();
  await expect(inspector(page)).toContainText("Nebula embedded");
  await expect(inspector(page)).not.toContainText("Nebula original");
});

test("a deletion during the text search stays deleted when the text result arrives", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection);
  const finish = await searchWithTextHeld(page, collection);
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Delete document", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(
    (await request.get(`/api/documents/${collection}/nebula`, { headers: admin })).status(),
  ).toBe(404);

  await finish();
  await expect(page.locator(".key-button", { hasText: /^nebula$/ })).toHaveCount(0);
  await expect(page.locator(".pagination-summary")).toHaveText("1–1 of 1 retrieved");
  // The inspector closed with the deletion and does not reopen on the old copy.
  await expect(page.getByText("Nebula original")).toHaveCount(0);
});
