import { readFile } from "node:fs/promises";
import { expect, login, test } from "./fixtures.ts";

// The console renders at most this many lines of one JSON result.
const LINE_BUDGET = 1_000;

test("a result over the line budget renders the budget and downloads in full", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const rows = 300;
  for (let index = 0; index < rows; index++) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key: `row-${index}`, ordinal: index, label: `Row ${index}` },
    });
    expect(response.status()).toBe(200);
  }

  await page.goto("/query");
  await login(page);
  const query = `FOR d IN ${collection} SORT d.ordinal RETURN d`;
  await page.getByRole("textbox", { name: "CGQL query", exact: true }).fill(query);
  const queried = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/search/query") && response.request().method() === "POST",
  );
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  expect((await queried).status()).toBe(200);

  const result = page.locator(".result-body");
  await expect(result.locator(".json-budget")).toContainText(
    `Showing the first ${LINE_BUDGET.toLocaleString("en-US")} of`,
  );
  await expect(result.locator(".json-code li")).toHaveCount(LINE_BUDGET);
  await expect(result).toContainText('"row-0"');
  await expect(result).not.toContainText(`"row-${rows - 1}"`);

  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download full JSON", exact: true }).click();
  const saved = JSON.parse(await readFile(await (await download).path(), "utf8"));
  const documents = Array.isArray(saved) ? saved : saved.results;
  expect(documents).toHaveLength(rows);
  expect(documents.at(-1)).toMatchObject({ _key: `row-${rows - 1}`, ordinal: rows - 1 });
});

test("the inspector prints a stored embedding as its length", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const embedding = Array.from({ length: 64 }, (_, index) => index / 64);
  const created = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "vectored", title: "Vectored", embedding },
  });
  expect(created.status()).toBe(200);
  const stored = await request.get(`/api/documents/${collection}/vectored`, { headers: admin });
  expect((await stored.json()).embedding).toHaveLength(64);

  await page.goto(`/collections/${collection}?doc=vectored`);
  await login(page);
  const inspector = page.locator(".inspector");
  await expect(inspector).toContainText('"[64 numbers, not shown]"');
  expect(await inspector.locator(".json-code li").count()).toBeLessThan(20);

  // Editing still starts from the stored document, vector included.
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const draft = JSON.parse(await page.getByRole("textbox", { name: "Document JSON" }).inputValue());
  expect(draft.embedding).toEqual(embedding);
});
