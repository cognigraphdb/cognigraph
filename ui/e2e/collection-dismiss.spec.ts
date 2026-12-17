import { expect, login, test } from "./fixtures.ts";
import { holdNext, row } from "./held-requests.ts";

for (const dismiss of ["button", "escape"]) {
  test(`a delete dismissed by ${dismiss} preserves the next draft in this visit`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    for (const key of ["a", "b", "c"]) {
      const result = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: key, title: key },
      });
      expect(result.status()).toBe(200);
    }
    await page.goto("/collections/" + collection);
    await login(page);
    const path = "/api/documents/" + collection + "/";
    await row(page, "a").click();
    const held = await holdNext(page, "DELETE", path + "a");
    await page.getByRole("button", { name: "Delete", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("button", { name: "Delete document" }).click();
    await held.arrived;
    await expect(dialog).toContainText("leaves the deletion in progress");
    if (dismiss === "button") await dialog.getByRole("button", { name: "Dismiss" }).click();
    else await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await row(page, "b").click();
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const text = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Unsaved" });
    await editor.fill(text);
    await held.answer();
    await expect(page.locator(".pagination-summary")).toHaveText("1–2 of 2 documents");
    await expect(editor).toHaveValue(text);
    expect((await request.get(path + "a", { headers: admin })).status()).toBe(404);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor).toHaveCount(0);
    await page.reload();
    await row(page, "b").click();
    await expect(page.locator(".inspector")).toContainText("Unsaved");
    await expect(row(page, "a")).toHaveCount(0);
  });
}
