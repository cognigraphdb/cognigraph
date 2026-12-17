import { expect, login, test } from "./fixtures.ts";

// The bind variables editor of the query console is named by its visible
// label, exactly (no generated colon), so assistive technology announces it
// and a click on the label focuses it.

test("the bind variables editor is named by its label", async ({ page }) => {
  await page.goto("/query");
  await login(page);
  const binds = page.getByRole("textbox", { name: "Bind variables", exact: true });
  await expect(binds).toBeVisible();
  await expect(page.getByText("Bind variables", { exact: true })).toBeVisible();

  await page.getByText("Bind variables", { exact: true }).click();
  await expect(binds).toBeFocused();

  await binds.fill('{"limit": 3}');
  await expect(binds).toHaveValue('{"limit": 3}');
  // The query editor keeps its own name; the two are told apart.
  await expect(page.getByRole("textbox", { name: "CGQL query", exact: true })).toBeVisible();
});
