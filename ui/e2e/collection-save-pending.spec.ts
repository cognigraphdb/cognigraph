import { expect, login, test } from "./fixtures.ts";
import { holdNext, row } from "./held-requests.ts";

// Save sends the text as it is at that moment. The editor takes nothing more
// until the answer: success closes it, and what was typed would be lost.

for (const outcome of ["saved", "refused"]) {
  test(`the editor takes no text while a save is pending, then ${outcome}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const data = { collection, _key: "only", title: "Before" };
    expect((await request.post("/api/documents", { headers: admin, data })).status()).toBe(200);
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "only").click();
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const text = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "After" });
    await editor.fill(text);
    const path = `/api/documents/${collection}/only`;
    if (outcome === "refused") diagnostics.allow("PATCH", path, 503);
    const save = await holdNext(
      page,
      "PATCH",
      path,
      outcome === "refused"
        ? async (route) => () => route.fulfill({ status: 503, json: { error: "synthetic" } })
        : undefined,
    );
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await save.arrived;
    await editor.focus();
    await page.keyboard.type("lost");
    await expect(editor).toHaveValue(text);
    await expect(editor).not.toBeEditable();
    await save.answer();
    if (outcome === "saved") {
      await expect(editor).toHaveCount(0);
      const stored = await request.get(path, { headers: admin });
      expect(await stored.json()).toMatchObject({ title: "After" });
      return;
    }
    await expect(page.locator(".inspector")).toContainText("synthetic");
    await expect(editor).toBeEditable();
    await expect(editor).toHaveValue(text);
    await editor.press("End");
    await page.keyboard.type(" ");
    await expect(editor).toHaveValue(`${text} `);
  });
}
