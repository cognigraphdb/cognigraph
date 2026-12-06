import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

/** The scripts the page has fetched so far, by path. */
function scriptLog(page: Page) {
  const paths: string[] = [];
  page.on("response", (response) => {
    const path = new URL(response.url()).pathname;
    if (path.endsWith(".js") && !paths.includes(path)) paths.push(path);
  });
  return paths;
}

test("the login page fetches one script, and the graph, query and Lua screens fetch theirs when opened", async ({
  page,
}) => {
  const scripts = scriptLog(page);
  await page.goto("/overview");
  await expect(page.getByRole("button", { name: "Sign in", exact: true })).toBeVisible();
  expect(scripts).toHaveLength(1);
  const [entry] = scripts;

  await login(page);
  expect(scripts).toEqual([entry]);

  await page.getByRole("link", { name: "Query", exact: true }).click();
  await expect(page.getByRole("textbox", { name: "CGQL query", exact: true })).toBeVisible();
  const afterQuery = scripts.length;
  expect(afterQuery).toBeGreaterThan(1);

  await page.getByRole("link", { name: "Graph", exact: true }).click();
  await expect(page.getByText("Start vertex", { exact: true })).toBeVisible();
  const afterGraph = scripts.length;
  expect(afterGraph).toBeGreaterThan(afterQuery);

  await page.getByRole("link", { name: "Lua", exact: true }).click();
  await expect(page.getByRole("textbox", { name: "Lua script", exact: true })).toBeVisible();
  expect(scripts.length).toBeGreaterThan(afterGraph);

  // Each chunk is served by the binary with the content type a module needs.
  for (const path of scripts) {
    const response = await page.request.get(path);
    expect(response.status(), path).toBe(200);
    expect(response.headers()["content-type"], path).toContain("javascript");
  }
});

test("a direct load of a split screen serves the page, then its chunk", async ({ page }) => {
  const scripts = scriptLog(page);
  await page.goto("/lua");
  await login(page);
  await expect(page.getByRole("textbox", { name: "Lua script", exact: true })).toBeVisible();
  expect(scripts.length).toBeGreaterThan(1);
});

test("a screen chunk the server no longer has shows a reload message, and the reload recovers", async ({
  page,
  baseURL,
  diagnostics,
}) => {
  await page.goto("/overview");
  await login(page);

  // As after an upgrade: this page names chunks the server no longer has.
  // The server's own answer for a missing chunk is used.
  const gone = new URL("/chunk-gone0000.js", String(baseURL)).toString();
  const missing = (url: URL) => url.pathname.endsWith(".js");
  await page.route(missing, async (route) => {
    const path = new URL(route.request().url()).pathname;
    diagnostics.allow("GET", path, 404);
    await route.fulfill({ response: await route.fetch({ url: gone }) });
  });
  await page.getByRole("link", { name: "Query", exact: true }).click();
  const failure = page.getByRole("alert").filter({ hasText: "could not be loaded" });
  await expect(failure).toBeVisible();
  await expect(page.getByRole("textbox", { name: "CGQL query", exact: true })).toHaveCount(0);
  // The rest of the console still works.
  await expect(page.getByRole("link", { name: "Collections", exact: true })).toBeVisible();

  await page.unroute(missing);
  await failure.getByRole("button", { name: "Reload the console", exact: true }).click();
  await expect(page.getByRole("textbox", { name: "CGQL query", exact: true })).toBeVisible();
});
