import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row } from "./held-requests.ts";

// The browser suite runs without an embedding provider, so the test answers
// for the embed route, the way the server does for a key that is gone.
test("embedding a document deleted meanwhile says so and does not bring it back", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  for (const _key of ["deleted", "kept"]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key, title: _key },
    });
    expect(response.status()).toBe(200);
  }
  const path = `/api/documents/${collection}/deleted`;
  diagnostics.allow("POST", "/api/documents/embed", 404);
  diagnostics.allow("GET", path, 404);
  let sent: Record<string, unknown> = {};
  const embed = await holdNext(page, "POST", "/api/documents/embed", async (route) => {
    sent = route.request().postDataJSON();
    const stored = await request.get(path, { headers: admin });
    const status = stored.status();
    return () => route.fulfill({ status, json: { error: `Document not found: ${path}` } });
  });
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "deleted").click();
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await embed.arrived;
  const deletion = await request.delete(path, { headers: admin });
  expect(deletion.status()).toBe(200);
  await embed.answer();
  await expect(
    page.getByText("Document deleted was deleted meanwhile. No embedding was stored."),
  ).toBeVisible();
  expect(sent).toMatchObject({ update: true, items: [{ _key: "deleted" }] });
  expect(sent).not.toHaveProperty("upsert");
  await expectRows(page, ["kept"]);
  await expect(inspector(page).locator(".key-block strong")).not.toHaveText("deleted");
  expect((await request.get(path, { headers: admin })).status()).toBe(404);
});
