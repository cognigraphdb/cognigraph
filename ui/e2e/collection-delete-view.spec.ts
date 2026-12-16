import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { holdNext, inspector, row } from "./held-requests.ts";

// What a confirmed deletion leaves on screen: while the page is read again it
// says so, and the keyboard goes on from the table instead of the page top.

interface View {
  page: Page;
  request: APIRequestContext;
  admin: Record<string, string>;
  collection: string;
}

async function open({ page, request, admin, collection }: View, count: number) {
  for (let index = 0; index < count; index++) {
    const _key = `row-${String(index).padStart(3, "0")}`;
    const data = { collection, _key, title: _key };
    const response = await request.post("/api/documents", { headers: admin, data });
    expect(response.status()).toBe(200);
  }
  await page.goto(`/collections/${collection}`);
  await login(page);
}

test("a page emptied by a deletion is loading until it is read again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await open({ page, request, admin, collection }, 26);
  await page.getByRole("button", { name: "Next page", exact: true }).click();
  await row(page, "row-025").click();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const read = await holdNext(page, "GET", "/api/documents");
  await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
  await read.arrived;
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(row(page, "row-025")).toHaveCount(0);
  const region = page.locator(".table-region");
  await expect(page.locator(".pagination-summary")).toHaveText("Loading documents…");
  await expect(region.locator(".empty-state")).toContainText("Loading documents…");
  await expect(region).not.toContainText("filters");
  await read.answer();
  await expect(page.locator(".pagination-summary")).toHaveText("1–25 of 25 documents");
});

test("a page that keeps rows is not called loading while it is read again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await open({ page, request, admin, collection }, 2);
  await row(page, "row-001").click();
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const read = await holdNext(page, "GET", "/api/documents");
  await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
  await read.arrived;
  await expect(row(page, "row-001")).toHaveCount(0);
  await expect(page.locator(".pagination-summary")).not.toContainText("Loading");
  await expect(row(page, "row-000")).toBeVisible();
  await read.answer();
  await expect(page.locator(".pagination-summary")).toHaveText("1–1 of 1 documents");
});

for (const how of ["waiting", "after Dismiss"]) {
  test(`focus goes to the table once a deletion is confirmed, ${how}`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    await open({ page, request, admin, collection }, 3);
    await row(page, "row-000").click();
    const opener = page.getByRole("button", { name: "Delete", exact: true });
    await opener.click();
    const dialog = page.getByRole("dialog");
    const path = `/api/documents/${collection}/row-000`;
    const deletion = await holdNext(page, "DELETE", path);
    await dialog.getByRole("button", { name: "Delete document" }).click();
    await deletion.arrived;
    if (how === "after Dismiss") {
      await dialog.getByRole("button", { name: "Dismiss" }).click();
      await expect(opener).toBeFocused();
    }
    await deletion.answer();
    await expect(page.locator(".pagination-summary")).toHaveText("1–2 of 2 documents");
    await expect(page.getByRole("region", { name: "Documents" })).toBeFocused();
    // The next Tab is in the table, not at the top of the page.
    await page.keyboard.press("Tab");
    await expect(page.getByRole("button", { name: "Select row-001" })).toBeFocused();
  });
}

for (const how of ["Cancel", "Escape"]) {
  test(`${how} returns focus to the button that opened the dialog`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    await open({ page, request, admin, collection }, 1);
    await row(page, "row-000").click();
    const opener = page.getByRole("button", { name: "Delete", exact: true });
    await opener.click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    if (how === "Cancel") await dialog.getByRole("button", { name: "Cancel" }).click();
    else await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(opener).toBeFocused();
    await expect(inspector(page)).toContainText("row-000");
  });
}
