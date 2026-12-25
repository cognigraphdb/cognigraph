import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

// The script console sends its parameters with the script and marks the line
// at which a script failed.

async function run(page: Page, script: string, params?: string) {
  await page.getByRole("textbox", { name: "Lua script", exact: true }).fill(script);
  if (params !== undefined) {
    await page.getByRole("textbox", { name: "Parameters", exact: true }).fill(params);
  }
  const answer = page.waitForResponse((response) => response.url().endsWith("/api/lua/execute"));
  await page.getByRole("button", { name: "Run script", exact: true }).click();
  return answer;
}

test("a script reads the parameters it is sent, numbers included", async ({ page }) => {
  await page.goto("/lua");
  await login(page);
  const answer = await run(
    page,
    'return graph.query("RETURN [@id, @ratio]", params)',
    '{"id": 9007199254740993, "ratio": 1.0}',
  );
  expect(answer.status()).toBe(200);
  expect(answer.request().postData()).toContain('"params":{"id":9007199254740993,"ratio":1.0}');
  await expect(page.locator(".result-body")).toContainText("9007199254740993");
  await expect(page.locator(".result-body")).toContainText("1.0");
});

test("parameters that are not JSON are refused before anything is sent", async ({ page }) => {
  await page.goto("/lua");
  await login(page);
  let sent = 0;
  page.on("request", (request) => {
    if (request.url().endsWith("/api/lua/execute")) sent += 1;
  });
  await page.getByRole("textbox", { name: "Parameters", exact: true }).fill("{");
  await page.getByRole("button", { name: "Run script", exact: true }).click();
  await expect(page.locator(".result-body")).toContainText("Parameters must be valid JSON");
  expect(sent).toBe(0);
});

test("the failing line is marked until the script changes", async ({ page, diagnostics }) => {
  diagnostics.allow("POST", "/api/lua/execute", 422);
  diagnostics.allow("POST", "/api/lua/execute", 400);
  await page.goto("/lua");
  await login(page);
  const script =
    "local function read(row)\n  return row.title.text\nend\nlocal t = read({})\nreturn t";
  expect((await run(page, script)).status()).toBe(422);
  const marks = page.locator(".cm-lintRange-error");
  await expect(marks).toHaveText("  return row.title.text");
  await expect(page.locator(".cm-lint-marker-error")).toHaveCount(1);
  await expect(page.getByLabel("Traceback")).toContainText("script:4");

  await page.getByRole("textbox", { name: "Lua script", exact: true }).fill("return 1");
  await expect(marks).toHaveCount(0);
  await expect(page.getByLabel("Traceback")).toHaveCount(0);

  // A script that does not parse is marked too.
  expect((await run(page, "local x = 1\nreturn x +")).status()).toBe(400);
  await expect(page.locator(".cm-lint-marker-error")).toHaveCount(1);
});
