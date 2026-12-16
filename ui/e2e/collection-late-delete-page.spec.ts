import { expect, login, test } from "./fixtures.ts";
import { holdNext, inspector, row } from "./held-requests.ts";

// A deletion on an earlier page is answered after the reader chose the next
// page. Its first row moves to the page before; the reader stays, unless they
// work with that row.

for (const scenario of [
  "nothing chosen",
  "row hidden by a filter",
  "row chosen",
  "row edited",
] as const) {
  test(`a late deletion after Next with ${scenario}`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    const key = (index: number) => `row-${String(index).padStart(3, "0")}`;
    for (let start = 0; start < 60; start += 20) {
      await Promise.all(
        Array.from({ length: 20 }, async (_, offset) => {
          const _key = key(start + offset);
          const category = _key === "row-025" || _key === "row-026" ? "policy" : "research";
          const response = await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key, title: _key, category },
          });
          expect(response.status()).toBe(200);
        }),
      );
    }
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "row-000").click();
    const deletion = await holdNext(page, "DELETE", `/api/documents/${collection}/row-000`);
    await page.getByRole("button", { name: "Delete", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
    await deletion.arrived;
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "Next page", exact: true }).click();
    await expect(inspector(page).locator(".key-block strong")).toHaveText("row-025");

    if (scenario === "row hidden by a filter") {
      await page.locator(".filters .ant-select").first().click();
      await page.locator(".ant-select-item-option-content", { hasText: /^research$/ }).click();
      await expect(row(page, "row-025")).toHaveCount(0);
      await expect(inspector(page)).toHaveCount(0);
    }
    if (scenario === "row chosen") await row(page, "row-025").click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const draft = JSON.stringify({ title: "Unsaved" });
    if (scenario === "row edited") {
      await page.getByRole("button", { name: "Edit", exact: true }).click();
      await editor.fill(draft);
    }
    await deletion.answer();

    if (scenario === "row chosen" || scenario === "row edited") {
      await expect(page.locator(".pagination-summary")).toHaveText("1–25 of 59 documents");
      await expect(inspector(page).locator(".key-block strong")).toHaveText("row-025");
      if (scenario === "row edited") await expect(editor).toHaveValue(draft);
      return;
    }
    const hidden = scenario === "row hidden by a filter";
    await expect(page.locator(".pagination-summary")).toHaveText(
      hidden ? "24 of 25 on this page" : "26–50 of 59 documents",
    );
    await expect(page.locator(".current-page")).toHaveText("2");
    const first = hidden ? 27 : 26;
    const keys = Array.from({ length: 51 - first }, (_, offset) => key(first + offset));
    await expect(page.locator(".key-button")).toHaveText(keys);
  });
}
