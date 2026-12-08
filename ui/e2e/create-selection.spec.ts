import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

async function seed(
  request: APIRequestContext,
  admin: Record<string, string>,
  collection: string,
  rows: { _key: string; title: string }[],
) {
  for (let start = 0; start < rows.length; start += 25) {
    await Promise.all(
      rows.slice(start, start + 25).map(async (row) => {
        const response = await request.post("/api/documents", {
          headers: admin,
          data: { collection, ...row },
        });
        expect(response.status()).toBe(200);
      }),
    );
  }
}

/** Creates a document through the console's dialog; returns its key. */
async function createThroughDialog(page: Page, title: string) {
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill(title);
  const created = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/documents") && response.request().method() === "POST",
  );
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  const response = await created;
  expect(response.status()).toBe(200);
  return String((await response.json())._key);
}

test("a create during a search shows and deletes the created document, not a search hit", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  // The search also tries its text as an exact document key.
  diagnostics.allow("GET", `/api/documents/${collection}/alpha`, 404);
  await seed(request, admin, collection, [
    { _key: "alpha-one", title: "alpha first" },
    { _key: "alpha-two", title: "alpha second" },
  ]);
  await page.goto(`/collections/${collection}`);
  await login(page);
  await page.getByRole("textbox", { name: "Search documents" }).fill("alpha");
  await expect(page.getByRole("button", { name: "alpha-one", exact: true })).toBeVisible();

  const key = await createThroughDialog(page, "Created during a search");
  const inspector = page.locator(".inspector");
  await expect(inspector).toContainText(key);
  await expect(inspector).not.toContainText("alpha-one");

  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const confirm = page.getByRole("dialog");
  await expect(confirm).toContainText("Created during a search");
  await confirm.getByRole("button", { name: "Delete document", exact: true }).click();
  await expect(confirm).toHaveCount(0);
  const read = (documentKey: string) =>
    request.get(`/api/documents/${collection}/${documentKey}`, { headers: admin });
  expect((await read(key)).status()).toBe(404);
  expect((await read("alpha-one")).status()).toBe(200);
  expect((await read("alpha-two")).status()).toBe(200);
});

test("a create on a later page keeps the page at its size and shows the created document", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(
    request,
    admin,
    collection,
    Array.from({ length: 50 }, (_, index) => ({
      _key: `row-${String(index).padStart(2, "0")}`,
      title: `Row ${index}`,
    })),
  );
  await page.goto(`/collections/${collection}`);
  await login(page);
  await page.getByRole("button", { name: "Next page", exact: true }).click();
  await expect(page.getByRole("button", { name: "2", exact: true })).toBeVisible();
  const rows = page.getByRole("button", { name: /^Select / });
  await expect(rows).toHaveCount(25);

  const key = await createThroughDialog(page, "Created on page two");
  await expect(page.locator(".inspector")).toContainText(key);
  await expect(rows).toHaveCount(25);
});
