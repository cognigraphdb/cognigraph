import type { APIRequestContext, Page, Request } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

// Every row carries a 30-entry list, so the join below runs rows × 30 × rows
// regular-expression tests over a long concatenation: seconds on a release
// server, longer on the debug build the suite runs, well inside the server's
// own query budget, so only the console can end it early. The data stays
// small and is removed after each test, so later tests (the snapshot export
// round-trip) do not carry it.
const ROWS = 200;
const slowQuery = (collection: string) =>
  `FOR a IN ${collection} FOR k IN a.ks LET s = (FOR b IN ${collection} ` +
  `FILTER REGEX_TEST(CONCAT(b.text, ${Array(24).fill("a.text").join(", ")}, b.text), ` +
  `"(x+x+)+y") RETURN 1) RETURN LENGTH(s)`;

async function seed(request: APIRequestContext, admin: Record<string, string>, collection: string) {
  const ks = Array.from({ length: 30 }, (_, index) => index);
  for (let start = 0; start < ROWS; start += 25) {
    await Promise.all(
      Array.from({ length: Math.min(25, ROWS - start) }, async (_, offset) => {
        const response = await request.post("/api/documents", {
          headers: admin,
          data: { collection, _key: `r${start + offset}`, text: "x".repeat(60), ks },
        });
        expect(response.status()).toBe(200);
      }),
    );
  }
}

test.afterEach(async ({ request, admin, collection }) => {
  const removed = await request.delete(`/api/collections/${collection}`, { headers: admin });
  expect(removed.status()).toBe(200);
});

/** Runs the slow query and, once its request is on the wire, returns a
 * promise of that request failing. */
async function runSlowQuery(page: Page, collection: string) {
  const query = slowQuery(collection);
  await page.getByRole("textbox", { name: "CGQL query", exact: true }).fill(query);
  const sent = page.waitForRequest(
    (request) =>
      request.url().endsWith("/api/search/query") &&
      request.method() === "POST" &&
      request.postDataJSON().query === query,
  );
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  const request = await sent;
  const failed = page.waitForEvent("requestfailed", {
    predicate: (candidate: Request) => candidate === request,
    timeout: 5_000,
  });
  // Wrapped: an async function returning the bare promise would wait on it.
  return { failed };
}

test("Cancel aborts a running query and the console runs the next one", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection);
  await page.goto("/query");
  await login(page);
  const { failed } = await runSlowQuery(page, collection);

  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  // The browser dropped the request before the server answered it.
  expect((await failed).failure()?.errorText).toContain("ERR_ABORTED");
  await expect(page.getByText("Cancelled", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Cancel", exact: true })).toHaveCount(0);

  await page.getByRole("textbox", { name: "CGQL query", exact: true }).fill("RETURN 41 + 1");
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  await expect(page.locator(".result-body")).toContainText("42");
});

test("leaving the query screen aborts the query still running", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection);
  await page.goto("/query");
  await login(page);
  const { failed } = await runSlowQuery(page, collection);

  await page.getByRole("link", { name: "Collections", exact: true }).click();
  expect((await failed).failure()?.errorText).toContain("ERR_ABORTED");
  await expect(page.getByRole("heading", { name: "Collections", exact: true })).toBeVisible();
});
