import { expect, login, test } from "./fixtures.ts";

// Values a JavaScript number cannot hold (beyond 2^53) and a float with a
// zero fraction. Written as raw JSON text so nothing on the test side parses them.
const LITERALS = ['"big": 9007199254740993', '"negative": -9007199254740993', '"ratio": 1.0'];
const squeeze = (text: string) => text.replaceAll(" ", "").replaceAll("\n", "");

test("stored numbers are shown and kept exactly in the inspector, its edits and CGQL results", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const fields = LITERALS.join(", ");
  const body = `{"collection": "${collection}", "_key": "wide", "title": "Wide numbers", ${fields}, "stats": {${fields}, "note": "before"}}`;
  const created = await request.post("/api/documents", {
    headers: { ...admin, "Content-Type": "application/json" },
    data: body,
  });
  expect(created.status()).toBe(200);
  const stored = async () =>
    squeeze(
      await (await request.get(`/api/documents/${collection}/wide`, { headers: admin })).text(),
    );
  for (const literal of LITERALS) expect(await stored()).toContain(squeeze(literal));

  // The document view and the inspector.
  await page.goto(`/collections/${collection}?doc=wide`);
  await login(page);
  const inspector = page.locator(".inspector");
  for (const literal of LITERALS) await expect(inspector).toContainText(literal);

  // Editing a sibling inside the same top-level object resends that object.
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = await editor.inputValue();
  for (const literal of LITERALS) expect(draft).toContain(literal);
  await editor.fill(draft.replace('"note": "before"', '"note": "after"'));
  const saved = page.waitForResponse(
    (response) =>
      response.url().endsWith(`/api/documents/${collection}/wide`) &&
      response.request().method() === "PATCH",
  );
  await page.getByRole("button", { name: "Save", exact: true }).click();
  const patch = await saved;
  expect(patch.status()).toBe(200);
  // The server keeps object keys in sorted order, so check members, not order.
  const stats = (text: string) => {
    const start = text.indexOf('"stats":{');
    return start < 0 ? "" : text.slice(start, text.indexOf("}", start) + 1);
  };
  for (const text of [squeeze(patch.request().postData() ?? ""), await stored()]) {
    const object = stats(text);
    for (const literal of [...LITERALS, '"note": "after"'])
      expect(object).toContain(squeeze(literal));
  }
  expect(Object.keys(JSON.parse(patch.request().postData() ?? "{}"))).toEqual(["stats"]);
  await expect(editor).toHaveCount(0);
  for (const literal of LITERALS) await expect(inspector).toContainText(literal);

  // CGQL results.
  await page.goto("/query");
  await page
    .getByRole("textbox", { name: "CGQL query", exact: true })
    .fill(`FOR d IN ${collection} FILTER d._key == "wide" RETURN d`);
  const queried = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/search/query") && response.request().method() === "POST",
  );
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  expect((await queried).status()).toBe(200);
  const result = page.locator(".result-body");
  for (const literal of LITERALS) await expect(result).toContainText(literal);
});
