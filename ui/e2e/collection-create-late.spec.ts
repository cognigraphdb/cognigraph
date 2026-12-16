import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { HeldRequest, holdNext, inspector, row } from "./held-requests.ts";

// A create is answered, or its read-back returns, after the operator moved
// on. The new document is counted and announced, and whatever they opened
// since stays as it is.

const editor = (page: Page) => page.getByRole("textbox", { name: "Document JSON" });
const title = (page: Page) =>
  page.getByRole("dialog").getByRole("textbox", { name: "Title", exact: true });

async function startCreate(page: Page, text: string) {
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  await title(page).fill(text);
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Create document", exact: true })
    .click();
}

async function startDraft(page: Page, key: string) {
  await row(page, key).click();
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const draft = JSON.stringify({ ...JSON.parse(await editor(page).inputValue()), title: "Draft" });
  await editor(page).fill(draft);
  return draft;
}

test.beforeEach(async ({ page, request, admin, collection }) => {
  for (const _key of ["row-0", "row-1"]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key, title: _key },
    });
    expect(response.status()).toBe(200);
  }
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(page.locator(".pagination-summary")).toHaveText("1–2 of 2 documents");
});

async function announced(page: Page) {
  await expect(page.getByText("Document created through the API", { exact: true })).toBeVisible();
  await expect(page.locator(".pagination-summary")).toHaveText("1–3 of 3 documents");
  await expect(page.locator(".key-button")).toHaveCount(3);
}

test("a dismissed create keeps a draft started before its answer", async ({ page }) => {
  const post = await holdNext(page, "POST", "/api/documents");
  await startCreate(page, "Slow create");
  await post.arrived;
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("Dismissing this dialog leaves the creation in progress.");
  await dialog.getByRole("button", { name: "Dismiss", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  const draft = await startDraft(page, "row-1");
  await post.answer();
  await announced(page);
  await expect(editor(page)).toHaveValue(draft);
  await expect(inspector(page).locator(".key-block strong")).toHaveText("row-1");
});

test("a dismissed create keeps the next create dialog and its text", async ({ page }) => {
  const post = await holdNext(page, "POST", "/api/documents");
  await startCreate(page, "First");
  await post.arrived;
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  await title(page).fill("Second");
  await post.answer();
  await announced(page);
  await expect(title(page)).toHaveValue("Second");
  // The second one still works, and takes the selection as usual.
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Create document", exact: true })
    .click();
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(inspector(page)).toContainText("Second");
});

for (const opened of ["draft", "create dialog", "delete confirmation"] as const) {
  test(`a create's read-back keeps a ${opened} opened meanwhile`, async ({ page, collection }) => {
    const prefix = `/api/documents/${collection}/`;
    const read = new HeldRequest();
    await page.route(
      (url) => url.pathname.startsWith(prefix),
      (route) => read.run(route),
      { times: 1 },
    );
    await startCreate(page, "Created");
    await read.arrived;
    const dialog = page.getByRole("dialog");
    await expect(dialog).toHaveCount(0);
    let draft = "";
    if (opened === "draft") {
      draft = await startDraft(page, "row-1");
    } else if (opened === "create dialog") {
      await page.getByRole("button", { name: "Create document", exact: true }).click();
      await title(page).fill("Second");
    } else {
      await row(page, "row-1").click();
      await page.getByRole("button", { name: "Delete", exact: true }).click();
      await expect(dialog).toContainText("row-1");
    }
    await read.answer();
    await announced(page);
    if (opened === "draft") await expect(editor(page)).toHaveValue(draft);
    else if (opened === "create dialog") await expect(title(page)).toHaveValue("Second");
    else await expect(dialog).toContainText("row-1");
  });
}
