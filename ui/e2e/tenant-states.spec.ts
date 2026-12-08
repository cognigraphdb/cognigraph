import type { Page, Route } from "@playwright/test";
import { edition, expect, login, test } from "./fixtures.ts";

// These tests answer the tenant routes themselves, with the shapes the
// multi-tenant server sends, to reach states a test cannot produce on demand:
// a record carrying the deletion mark of a deletion that did not finish, the
// lifecycle calls, and the 409 for store files already on disk. Sign-in and
// the console are the real server.

const hostSecret = process.env.CG_UI_TEST_HOST_PASSWORD;

type Tenant = {
  name: string;
  status: "active" | "suspended";
  created_at: number;
  store_open: boolean;
  deleting_since?: number;
};

/// Serves GET /api/tenants from `tenants`, and the status change and DELETE
/// calls against it. Returns the calls made, as "METHOD path".
async function serveTenants(page: Page, tenants: Tenant[]) {
  const calls: string[] = [];
  const respond = async (route: Route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    calls.push(`${request.method()} ${path}`);
    if (request.method() === "GET" && path === "/api/tenants") {
      return route.fulfill({ json: { tenants, count: tenants.length, open_stores: 0 } });
    }
    const name = decodeURIComponent(path.replace("/api/tenants/", ""));
    const index = tenants.findIndex((tenant) => tenant.name === name);
    if (request.method() === "DELETE" && index >= 0) {
      tenants.splice(index, 1);
      return route.fulfill({ json: { deleted: true, quarantined: [`${name}.redb.deleted-1`] } });
    }
    if (request.method() === "POST" && index >= 0) {
      const { status } = request.postDataJSON() as { status: Tenant["status"] };
      (tenants[index] as Tenant).status = status;
      return route.fulfill({ json: tenants[index] });
    }
    return route.fallback();
  };
  await page.route("**/api/tenants", respond);
  await page.route("**/api/tenants/*", respond);
  return calls;
}

async function signInAsHost(page: Page) {
  if (!hostSecret) throw new Error("Host bootstrap credentials are required.");
  await page.goto("/");
  await login(page, "host-admin", hostSecret);
  await expect(page.getByRole("heading", { name: "Tenants", exact: true })).toBeVisible();
}

const created_at = Math.floor(Date.now() / 1000) - 3600;

if (edition === "enterprise") {
  test("a tenant whose deletion did not finish is shown as Deleting and can be finished", async ({
    page,
  }) => {
    const calls = await serveTenants(page, [
      {
        name: "acme",
        status: "suspended",
        created_at,
        store_open: false,
        deleting_since: created_at + 60,
      },
    ]);
    await signInAsHost(page);
    const row = page.getByRole("row").filter({ hasText: "acme" });
    await expect(row.getByText("Deleting", { exact: true })).toBeVisible();
    await expect(row.getByText("Suspended", { exact: true })).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Resume" })).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Set up admin" })).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Suspend" })).toHaveCount(0);

    await row.getByText("Deleting", { exact: true }).hover();
    await expect(page.getByRole("tooltip")).toContainText("has not finished");

    await row.getByRole("button", { name: "Finish deletion" }).click();
    await page.getByRole("button", { name: "Delete tenant" }).click();
    await expect(page.getByText("Deleted tenant acme", { exact: true })).toBeVisible();
    await expect(page.getByRole("row").filter({ hasText: "acme" })).toHaveCount(0);
    expect(calls).toContain("DELETE /api/tenants/acme");
    expect(calls.filter((call) => call.startsWith("POST"))).toEqual([]);
  });

  test("active and suspended tenants keep their actions", async ({ page }) => {
    await serveTenants(page, [{ name: "beta", status: "active", created_at, store_open: true }]);
    await signInAsHost(page);
    const row = page.getByRole("row").filter({ hasText: "beta" });
    await expect(row.getByText("Active", { exact: true })).toBeVisible();
    await expect(row.getByRole("button", { name: "Set up admin" })).toBeEnabled();
    await expect(row.getByRole("button", { name: "Delete", exact: true })).toBeVisible();

    await row.getByRole("button", { name: "Suspend" }).click();
    await page.getByRole("button", { name: "Suspend", exact: true }).last().click();
    await expect(row.getByText("Suspended", { exact: true })).toBeVisible();
    await expect(row.getByRole("button", { name: "Resume" })).toBeVisible();
    await expect(row.getByRole("button", { name: "Set up admin" })).toBeDisabled();
    await expect(row.getByRole("button", { name: "Delete", exact: true })).toBeVisible();
    await expect(row.getByRole("button", { name: "Finish deletion" })).toHaveCount(0);
  });

  test("creating a tenant over existing store files explains the CLI adoption flag", async ({
    page,
    diagnostics,
  }) => {
    await serveTenants(page, []);
    diagnostics.allow("POST", "/api/tenants", 409);
    await page.route("**/api/tenants", async (route) => {
      if (route.request().method() !== "POST") return route.fallback();
      await route.fulfill({
        status: 409,
        json: {
          error:
            "tenant `gamma` has no record, but COGNIGRAPH_DATA_DIR holds its store files (gamma.redb); set adopt_existing_store to attach them, or move them away first",
        },
      });
    });

    await signInAsHost(page);
    await page.getByRole("button", { name: "Create tenant" }).click();
    const dialog = page.getByRole("dialog", { name: "Create a tenant" });
    await dialog.getByRole("textbox", { name: "Tenant name" }).fill("gamma");
    await dialog.getByRole("button", { name: "Create tenant" }).click();
    await expect(dialog.getByText("Store files for this tenant already exist")).toBeVisible();
    await expect(dialog).toContainText("cognigraph tenant create gamma --adopt");
    await expect(dialog).not.toContainText("adopt_existing_store");
  });

  test("a tenant name outside the rule is caught in the form and never sent", async ({ page }) => {
    const calls = await serveTenants(page, []);
    await signInAsHost(page);
    await page.getByRole("button", { name: "Create tenant" }).click();
    const dialog = page.getByRole("dialog", { name: "Create a tenant" });
    const name = dialog.getByRole("textbox", { name: "Tenant name" });
    await name.fill("Acme Corp");
    await dialog.getByRole("button", { name: "Create tenant" }).click();
    await expect(
      dialog.getByText("Use only lowercase letters a-z, digits and hyphens."),
    ).toBeVisible();
    await name.fill("-acme");
    await expect(dialog.getByText("Start with a letter or a digit, not a hyphen.")).toBeVisible();
    expect(calls.filter((call) => call.startsWith("POST"))).toEqual([]);
    // Still signed in: the form refused the name, not the server.
    await expect(page.getByRole("heading", { name: "Tenants", exact: true })).toBeVisible();
    await expect(dialog).toBeVisible();
  });
}
