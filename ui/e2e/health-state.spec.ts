import { expect, login, test } from "./fixtures.ts";

const isPath = (path: string) => (url: URL) => url.pathname === path;

test("a failed database ping shows a reachable server with the database unavailable", async ({
  page,
  diagnostics,
}) => {
  diagnostics.allow("GET", "/health/database", 503);
  await page.route(isPath("/health/database"), (route) =>
    route.fulfill({
      status: 503,
      contentType: "application/json",
      body: JSON.stringify({ status: "error", database: "disconnected", error: "ping failed" }),
    }),
  );
  await page.goto("/overview");
  await login(page);
  const top = page.locator(".top-health");
  await expect(top).toHaveText("Database unavailable");
  await expect(top).toHaveAttribute("data-health", "warning");
  await expect(page.getByText("System offline", { exact: true })).toHaveCount(0);
});

test("while the server looks unreachable the collection says so, and a check loads it", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const created = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "reachable", title: "Loaded after the check" },
  });
  expect(created.status()).toBe(200);
  // The health probe is dropped as an abandoned request would be. One
  // matcher instance: unroute finds a route by the same URL argument.
  const health = isPath("/health");
  await page.route(health, (route) => route.abort("aborted"));
  await page.goto(`/collections/${collection}`);
  await login(page);

  await expect(page.locator(".top-health")).toHaveText("Offline");
  await expect(page.getByText(/did not answer the last health check/)).toBeVisible();
  await expect(page.getByText("Server unreachable", { exact: true })).toBeVisible();
  await expect(page.getByText(/Change or reset the filters/)).toHaveCount(0);

  await page.unroute(health);
  await page.getByRole("button", { name: "Check connection", exact: true }).click();
  await expect(page.locator(".top-health")).toHaveText("Healthy");
  await expect(page.getByRole("button", { name: "reachable", exact: true })).toBeVisible();
  await expect(page.getByText(/did not answer the last health check/)).toHaveCount(0);
});
