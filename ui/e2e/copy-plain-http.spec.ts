import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

// The disposable server listens on 127.0.0.1, which browsers treat as a
// secure context. To open the console as it is reached over plain HTTP on a
// network name, the page loads from a `.test` host and every request to that
// host is forwarded to the real server, so the page itself runs on a plain
// HTTP origin that is not localhost.
const PLAIN_HOST = "cognigraph-console.test";

async function openOverPlainHttp(page: Page, baseURL: string, path: string) {
  const real = new URL(baseURL);
  const plain = `http://${PLAIN_HOST}:${real.port}`;
  await page.route(
    (url) => url.hostname === PLAIN_HOST,
    async (route) => {
      const target = new URL(route.request().url());
      target.protocol = real.protocol;
      target.host = real.host;
      await route.fulfill({ response: await route.fetch({ url: target.toString() }) });
    },
  );
  await page.goto(`${plain}${path}`);
  expect(await page.evaluate(() => window.isSecureContext)).toBe(false);
  expect(await page.evaluate(() => typeof navigator.clipboard)).toBe("undefined");
}

const selection = (page: Page) => page.evaluate(() => window.getSelection()?.toString() ?? "");

test("on a plain HTTP origin the token copy reports the failure and selects the token", async ({
  page,
  baseURL,
}) => {
  await openOverPlainHttp(page, String(baseURL), "/users/admin");
  await login(page);
  await page.getByRole("button", { name: "New token", exact: true }).click();
  const create = page.getByRole("dialog");
  await create.getByRole("textbox", { name: "Token name", exact: true }).fill("copy check");
  await create.getByRole("button", { name: "Issue token", exact: true }).click();

  const grant = page.getByRole("dialog", { name: /API token for admin/ });
  const token = (await grant.locator(".token-plaintext code").textContent()) ?? "";
  expect(token.length).toBeGreaterThan(16);
  await grant.getByRole("button", { name: "Copy", exact: true }).click();
  await expect(grant.getByRole("alert")).toContainText("token is selected");
  await expect(grant.getByRole("button", { name: "Copied" })).toHaveCount(0);
  expect(await selection(page)).toBe(token);
});

test("on a plain HTTP origin the document key copy reports the failure and selects the key", async ({
  page,
  baseURL,
  request,
  admin,
  collection,
}) => {
  const created = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "copy-me", title: "Copy check" },
  });
  expect(created.status()).toBe(200);
  await openOverPlainHttp(page, String(baseURL), `/collections/${collection}`);
  await login(page);
  await page.getByRole("button", { name: "copy-me", exact: true }).click();
  const inspector = page.locator(".inspector");
  await inspector.getByRole("button", { name: "Copy document key", exact: true }).click();
  await expect(inspector.getByRole("alert")).toContainText("key is selected");
  expect(await selection(page)).toBe("copy-me");
});

test("a copy the browser refuses reports the failure on a secure origin too", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const created = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "refused", title: "Refused copy" },
  });
  expect(created.status()).toBe(200);
  await page.addInitScript(() => {
    navigator.clipboard.writeText = () =>
      Promise.reject(new DOMException("Write permission denied.", "NotAllowedError"));
  });
  await page.goto(`/collections/${collection}`);
  await login(page);
  await page.getByRole("button", { name: "refused", exact: true }).click();
  const inspector = page.locator(".inspector");
  await inspector.getByRole("button", { name: "Copy document key", exact: true }).click();
  await expect(inspector.getByRole("alert")).toContainText("refused");
  expect(await selection(page)).toBe("refused");
});
