import { randomBytes, randomUUID } from "node:crypto";
import type { APIRequestContext, Page } from "@playwright/test";
import { edition, expect, headers, login, test } from "./fixtures.ts";

// Usernames are unique per tenant. When one name and password open accounts
// in two tenants the server asks for the tenant, and the login form offers it.

const TENANT_REQUIRED =
  "These credentials open accounts in more than one tenant. Enter the tenant to sign in to.";

const tenantField = (page: Page) => page.getByRole("textbox", { name: "Tenant", exact: true });
const tenantLink = (page: Page) =>
  page.getByRole("button", { name: "Sign in to a specific tenant", exact: true });

async function fillCredentials(page: Page, username: string, secret: string, tenant?: string) {
  await page.getByRole("textbox", { name: "Username", exact: true }).fill(username);
  await page.getByRole("textbox", { name: "Password", exact: true }).fill(secret);
  if (tenant !== undefined) await tenantField(page).fill(tenant);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
}

/** The tenant of the session the console holds, as the server reports it. */
async function sessionTenant(page: Page, request: APIRequestContext) {
  const token = await page.evaluate(() => sessionStorage.getItem("cognigraph-api-token"));
  const response = await request.get("/api/auth/session", {
    headers: { Authorization: `Bearer ${token}` },
  });
  expect(response.status()).toBe(200);
  return ((await response.json()) as { user: { tenant: string } }).user.tenant;
}

if (edition === "enterprise") {
  test("one name and password in two tenants: the form asks for the tenant and signs in to each", async ({
    page,
    request,
    admin,
    diagnostics,
  }) => {
    const hostSecret = process.env.CG_UI_TEST_HOST_PASSWORD;
    if (!hostSecret) throw new Error("Host bootstrap credentials are required.");
    const tenant = `qa-${randomUUID().slice(0, 8)}`;
    const username = `shared-${randomUUID().slice(0, 8)}`;
    const secret = randomBytes(18).toString("base64url");

    const host = await headers(request, "host-admin", hostSecret);
    expect(
      (await request.post("/api/tenants", { headers: host, data: { name: tenant } })).status(),
    ).toBe(200);
    expect(
      (
        await request.post(`/api/tenants/${tenant}/admin`, {
          headers: host,
          data: { username, password: secret },
        })
      ).status(),
    ).toBe(200);
    expect(
      (
        await request.post("/api/users", {
          headers: admin,
          data: { username, password: secret, role: "viewer" },
        })
      ).status(),
    ).toBe(200);

    diagnostics.allow("POST", "/api/auth/login", 401);
    await page.goto("/");
    // Enterprise offers the field behind a link; the server's answer opens it.
    await expect(tenantLink(page)).toBeVisible();
    await expect(tenantField(page)).toHaveCount(0);
    await fillCredentials(page, username, secret);
    await expect(page.getByText(TENANT_REQUIRED, { exact: true })).toBeVisible();
    await expect(tenantField(page)).toBeFocused();

    await tenantField(page).fill(tenant);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    await expect(page.getByRole("button", { name: "Sign out", exact: true })).toBeVisible();
    expect(await sessionTenant(page, request)).toBe(tenant);

    // Opened by the link, before any answer asks for it.
    await page.getByRole("button", { name: "Sign out", exact: true }).click();
    await tenantLink(page).click();
    await expect(tenantField(page)).toBeFocused();
    await fillCredentials(page, username, secret, "default");
    await expect(page.getByRole("button", { name: "Sign out", exact: true })).toBeVisible();
    expect(await sessionTenant(page, request)).toBe("default");
  });
}

if (edition === "community") {
  test("the tenant field appears only when the server asks for it", async ({
    page,
    request,
    diagnostics,
  }) => {
    const secret = process.env.CG_UI_TEST_PASSWORD as string;
    // A Community server holds one tenant and never asks; this answers the
    // first sign-in as a server that does, and leaves the rest to the server.
    let asked = false;
    await page.route("**/api/auth/login", async (route) => {
      const body = route.request().postDataJSON() as { tenant?: string };
      if (!asked && body.tenant === undefined) {
        asked = true;
        return route.fulfill({
          status: 401,
          json: {
            error:
              "Authentication error: these credentials open accounts in more than one tenant; sign in with `tenant`",
            code: "tenant_required",
          },
        });
      }
      return route.continue();
    });
    diagnostics.allow("POST", "/api/auth/login", 401);
    await page.goto("/");
    await expect(page.getByRole("textbox", { name: "Username", exact: true })).toBeVisible();
    await expect(tenantField(page)).toHaveCount(0);
    await expect(tenantLink(page)).toHaveCount(0);

    await fillCredentials(page, "admin", secret);
    await expect(page.getByText(TENANT_REQUIRED, { exact: true })).toBeVisible();
    await expect(tenantField(page)).toBeFocused();
    await tenantField(page).fill("default");
    const sent = page.waitForRequest("**/api/auth/login");
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    expect((await sent).postDataJSON()).toEqual({
      username: "admin",
      password: secret,
      tenant: "default",
    });
    await expect(page.getByRole("button", { name: "Sign out", exact: true })).toBeVisible();
    expect(await sessionTenant(page, request)).toBe("default");
  });

  test("a sign-in without a tenant sends none", async ({ page }) => {
    const sent = page.waitForRequest("**/api/auth/login");
    await page.goto("/");
    await login(page);
    expect(Object.keys((await sent).postDataJSON() as object).sort()).toEqual([
      "password",
      "username",
    ]);
  });
}
