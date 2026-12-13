import { expect, login, test } from "./fixtures.ts";

// Bind values typed in the query console reach the server with their exact
// number text, on the automatic validation request and on Run, and CGQL
// compares and returns those exact values.

const BINDS =
  '{"id": 9007199254740993, "below": 9007199254740992, "nested": {"limits": ' +
  '[18446744073709551615, -9223372036854775808, 9007199254740991], "ratio": 1.0}}';
const QUERY =
  "RETURN { id: @id, same: @id == 9007199254740993, neighbor: @id == @below, nested: @nested }";

test("bind integers past 2^53 and at the 64-bit limits are sent and returned exactly", async ({
  page,
}) => {
  await page.goto("/query");
  await login(page);
  const bodies: string[] = [];
  page.on("request", (request) => {
    if (new URL(request.url()).pathname === "/api/search/query" && request.method() === "POST") {
      const body = request.postData() ?? "";
      // Only requests for the query under test, not the default query's validation.
      if (body.includes("@nested")) bodies.push(body);
    }
  });
  // The bind editor has no accessible name of its own; it is the textarea of its form item.
  await page.locator(".bind-vars textarea").fill(BINDS);
  await page.getByRole("textbox", { name: "CGQL query", exact: true }).fill(QUERY);
  // The automatic validation request carries the same values.
  await expect.poll(() => bodies.length, { timeout: 5_000 }).toBeGreaterThan(0);

  const run = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/search/query") &&
      response.request().method() === "POST" &&
      !(response.request().postDataJSON().query as string).startsWith("EXPLAIN"),
  );
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  const response = await run;
  expect(response.status()).toBe(200);

  const exactBinds =
    '"bind_vars":{"id":9007199254740993,"below":9007199254740992,"nested":{"limits":' +
    '[18446744073709551615,-9223372036854775808,9007199254740991],"ratio":1.0}}';
  expect(bodies.length).toBeGreaterThan(1);
  for (const body of bodies) expect(body).toContain(exactBinds);

  const answer = await response.text();
  expect(answer).toContain('"id":9007199254740993');
  expect(answer).toContain('"same":true');
  expect(answer).toContain('"neighbor":false');
  expect(answer).toContain("18446744073709551615");
  expect(answer).toContain("-9223372036854775808");
  const result = page.locator(".result-body");
  await expect(result).toContainText("9007199254740993");
  await expect(result).toContainText("18446744073709551615");
});
