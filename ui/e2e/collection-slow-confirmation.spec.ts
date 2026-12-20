import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row, search } from "./held-requests.ts";

// A search result that disagrees with a read recorded while it was out waits
// for a fresh read of the disputed document. When that read is slow, the
// other hits are shown after a short wait; the disputed document keeps what
// the screen already showed, with its inspector open, until the read lands.

const embed = "/api/documents/embed";
const text = "/api/search/text";
const summary = (page: Page) => page.locator(".pagination-summary");
const generate = (page: Page) =>
  page.getByRole("button", { name: "Generate embedding", exact: true });

test("a slow confirmation read holds back only the disputed hit", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const path = `/api/documents/${collection}/alpha`;
  for (const [key, title] of [
    ["alpha", "Alpha first"],
    ["beta", "Mentions alpha"],
  ]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key: key, title },
    });
    expect(response.status()).toBe(200);
  }
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "alpha").click();
  await expect(inspector(page)).toContainText("Alpha first");

  // The text search reads the first version and its answer is held.
  const searched = await holdNext(page, "POST", text);
  await search(page, "alpha");
  await searched.arrived;
  await searched.commit();
  await expectRows(page, ["alpha"]);

  // Another writer saves alpha; an embedding's read-back records that version.
  const saved = await request.patch(path, { headers: admin, data: { title: "Alpha second" } });
  expect(saved.status()).toBe(200);
  await page.route(`**${embed}`, (route) => route.fulfill({ json: { model: "test" } }));
  await generate(page).click();
  await expect(page.getByText(/Embedded through test/)).toBeVisible();
  await expect(inspector(page)).toContainText("Alpha second");

  // The search answers with the first version: alpha is read again, slowly.
  const confirmation = await holdNext(page, "GET", path);
  await searched.answer();
  await confirmation.arrived;
  await expectRows(page, ["alpha", "beta"]);
  // The search is still settling, and says so.
  await expect(summary(page)).toHaveText("Loading documents…");
  await expect(inspector(page)).toContainText("Alpha second");
  await expect(inspector(page)).not.toContainText("Alpha first");

  await confirmation.answer();
  await expectRows(page, ["alpha", "beta"]);
  await expect(inspector(page)).toContainText("Alpha second");
  await expect(summary(page)).toContainText("1–2 of 2 retrieved");
  await expect(page.locator(".panel-loading")).toHaveCount(0);
});
