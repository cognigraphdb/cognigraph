import { randomUUID } from "node:crypto";
import type { APIRequestContext, Page } from "@playwright/test";
import { expect, headers, login, test } from "./fixtures.ts";

async function createUser(request: APIRequestContext, admin: Record<string, string>) {
  const username = `pw-${randomUUID()}`;
  const secret = randomUUID();
  const response = await request.post("/api/users", {
    headers: admin,
    data: { username, password: secret, role: "editor" },
  });
  expect(response.status()).toBe(200);
  return { username, secret };
}

async function sessionStatus(request: APIRequestContext, auth: Record<string, string>) {
  return (await request.get("/api/auth/session", { headers: auth })).status();
}

async function openAccountItem(page: Page, item: string) {
  await page.getByRole("button", { name: "Account", exact: true }).click();
  await page.getByRole("menuitem", { name: item, exact: true }).click();
}

async function changeOwnPassword(page: Page, current: string, next: string) {
  await openAccountItem(page, "Change password");
  const dialog = page.getByRole("dialog", { name: "Change your password" });
  await dialog.getByLabel("Current password", { exact: true }).fill(current);
  await dialog.getByLabel("New password", { exact: true }).fill(next);
  await dialog.getByLabel("Confirm the new password", { exact: true }).fill(next);
  await dialog.getByRole("button", { name: "Change password", exact: true }).click();
  return dialog;
}

test("a password set by a variable is refused with the server's words and the session stays", async ({
  page,
  diagnostics,
}) => {
  diagnostics.allow("POST", "/api/auth/password", 403);
  await page.goto("/collections");
  await login(page);
  const dialog = await changeOwnPassword(
    page,
    process.env.CG_UI_TEST_PASSWORD ?? "",
    "another-pass-1",
  );
  await expect(dialog).toContainText("COGNIGRAPH_ADMIN_PASSWORD");
  await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(page.getByRole("button", { name: "Sign out", exact: true })).toBeVisible();
});

test("a user changes their own password, signs in again with it, and a wrong current one keeps the session", async ({
  page,
  request,
  admin,
  diagnostics,
}) => {
  diagnostics.allow("POST", "/api/auth/password", 401);
  const { username, secret } = await createUser(request, admin);
  const other = await headers(request, username, secret);
  await page.goto("/collections");
  await login(page, username, secret);

  const wrong = await changeOwnPassword(page, "not-the-password", "fresh-pass-1");
  await expect(wrong).toContainText("the current password is not correct");
  await wrong.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(page.getByRole("button", { name: "Sign out", exact: true })).toBeVisible();

  const fresh = `fresh-${randomUUID()}`;
  await changeOwnPassword(page, secret, fresh);
  await expect(page.getByRole("heading", { name: "CogniGraph Console" })).toBeVisible();
  expect(await sessionStatus(request, other)).toBe(401);
  expect(
    (await request.post("/api/auth/login", { data: { username, password: secret } })).status(),
  ).toBe(401);
  await login(page, username, fresh);
});

test("sign out everywhere ends every session of the signed-in user", async ({
  page,
  request,
  admin,
}) => {
  const { username, secret } = await createUser(request, admin);
  const other = await headers(request, username, secret);
  await page.goto("/collections");
  await login(page, username, secret);
  await openAccountItem(page, "Sign out everywhere");
  await expect(page.getByRole("heading", { name: "CogniGraph Console" })).toBeVisible();
  expect(await sessionStatus(request, other)).toBe(401);
});

test("an Admin resets a user's password and ends their sessions; not their own", async ({
  page,
  request,
  admin,
}) => {
  const { username, secret } = await createUser(request, admin);
  const first = await headers(request, username, secret);
  await page.goto(`/users/${username}`);
  await login(page);

  await page.getByRole("button", { name: "End sessions", exact: true }).click();
  await page.getByRole("button", { name: "End", exact: true }).click();
  await expect(page.getByText(`Ended every session of ${username}`)).toBeVisible();
  expect(await sessionStatus(request, first)).toBe(401);

  const second = await headers(request, username, secret);
  const fresh = `reset-${randomUUID()}`;
  await page.getByRole("button", { name: "Reset password", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: `Reset the password of ${username}` });
  await dialog.getByLabel("New password", { exact: true }).fill(fresh);
  await dialog.getByLabel("Confirm the new password", { exact: true }).fill(fresh);
  await dialog.getByRole("button", { name: "Reset password", exact: true }).click();
  await expect(page.getByText(`Password of ${username} reset; their sessions ended`)).toBeVisible();
  expect(await sessionStatus(request, second)).toBe(401);
  await headers(request, username, fresh);

  await page.goto("/users/admin");
  await expect(page.getByRole("button", { name: "Reset password", exact: true })).toBeDisabled();
  await expect(page.getByRole("button", { name: "End sessions", exact: true })).toBeDisabled();
});
