import type { APIRequestContext, Page, Response } from "@playwright/test";
import { expect, headers, login, test } from "./fixtures.ts";

// The editor validates a query by asking the server for its plan. That
// request never executes the query, whatever separates EXPLAIN from ANALYZE,
// and a query that starts with ANALYZE or repeats it is marked locally without
// a request.
// Run still executes EXPLAIN ANALYZE.

async function seeded(request: APIRequestContext) {
  const admin = await headers(request);
  const collection = `lint_${Date.now()}_${Math.floor(Math.random() * 1e6)}`;
  for (const key of ["a", "b", "c"]) {
    const created = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key: key, title: key },
    });
    expect(created.status()).toBe(200);
  }
  return collection;
}

/** Every query request that names the collection, with the server's answer. */
function queryResponses(page: Page, collection: string) {
  const seen: { query: string; answer: string }[] = [];
  page.on("response", async (response: Response) => {
    const request = response.request();
    if (new URL(response.url()).pathname !== "/api/search/query" || request.method() !== "POST") {
      return;
    }
    const query = request.postDataJSON().query as string;
    if (query.includes(collection)) seen.push({ query, answer: await response.text() });
  });
  return seen;
}

async function queryScreen(page: Page) {
  await page.goto("/query");
  await login(page);
  return page.getByRole("textbox", { name: "CGQL query", exact: true });
}

test("validation asks for the plan only, whatever separates EXPLAIN from ANALYZE", async ({
  page,
  request,
}) => {
  const collection = await seeded(request);
  const editor = await queryScreen(page);
  const seen = queryResponses(page, collection);
  const variants = [
    `EXPLAIN // inspect\nANALYZE FOR d IN ${collection} LIMIT 1 RETURN d`,
    `explain\n\n// first\n// second\n  AnAlYzE FOR d IN ${collection} LIMIT 2 RETURN d`,
    `EXPLAIN\tanalyze\nFOR d IN ${collection} LIMIT 3 RETURN d`,
    `EXPLAIN ANALYZE FOR d IN ${collection} LIMIT 4 RETURN d`,
  ];
  for (const [index, variant] of variants.entries()) {
    await editor.fill(variant);
    const marker = `LIMIT ${index + 1} `;
    await expect
      .poll(() => seen.filter(({ query }) => query.includes(marker)).length, { timeout: 5_000 })
      .toBeGreaterThan(0);
  }
  expect(seen.length).toBeGreaterThanOrEqual(variants.length);
  for (const { query, answer } of seen) {
    expect(answer, query).toContain('"collection_scan"');
    expect(answer, query).not.toContain('"analyze":true');
    expect(answer, query).not.toContain('"stats"');
  }
});

test("a query that starts with ANALYZE is marked in the editor and never sent", async ({
  page,
  request,
}) => {
  const collection = await seeded(request);
  const editor = await queryScreen(page);
  const seen = queryResponses(page, collection);
  await editor.fill(`// leading\nANALYZE FOR d IN ${collection} RETURN d`);
  const mark = page.locator(".cm-lintRange-error");
  await expect(mark).toBeVisible();
  await mark.hover();
  await expect(page.locator(".cm-tooltip-lint")).toContainText("ANALYZE must follow EXPLAIN");
  expect(seen).toEqual([]);
});

test("a repeated ANALYZE is marked in the editor and never sent as a plan that runs", async ({
  page,
  request,
}) => {
  const collection = await seeded(request);
  const editor = await queryScreen(page);
  const seen = queryResponses(page, collection);
  const mark = page.locator(".cm-lintRange-error");
  for (const prefix of [
    "EXPLAIN //note\nANALYZE ANALYZE",
    "EXPLAIN ANALYZE ANALYZE",
    "explain\n  AnAlYzE\t// again\n\tanalyze",
  ]) {
    // A query without a diagnostic first, so the mark below is this one's.
    await editor.fill("RETURN 1");
    await expect(mark).toHaveCount(0);
    await editor.fill(`${prefix} FOR d IN ${collection} RETURN d`);
    await expect(mark).toBeVisible();
    await expect(mark).toHaveText(/^analyze$/i);
    await mark.hover();
    await expect(page.locator(".cm-tooltip-lint")).toContainText("ANALYZE may be given only once");
  }
  expect(seen).toEqual([]);
});

test("Run sends EXPLAIN ANALYZE as typed and the server executes it", async ({ page, request }) => {
  const collection = await seeded(request);
  const editor = await queryScreen(page);
  const typed = `EXPLAIN // inspect\nANALYZE FOR d IN ${collection} LIMIT 1 RETURN d`;
  await editor.fill(typed);
  const run = page.waitForResponse(
    (response) =>
      new URL(response.url()).pathname === "/api/search/query" &&
      response.request().postDataJSON().query === typed,
  );
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  const answer = await (await run).text();
  expect(answer).toContain('"analyze":true');
  expect(answer).toContain('"source_rows":1');
  expect(answer).toContain('"result_rows":1');
  await expect(page.locator(".result-body")).toContainText("result_rows");
});
