import { randomUUID } from "node:crypto";
import { expect, login, test } from "./fixtures.ts";

test("an Editor's console-created document holds only the entered fields and server stamps", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const username = `editor-${randomUUID()}`;
  const secret = randomUUID();
  const user = await request.post("/api/users", {
    headers: admin,
    data: { username, password: secret, role: "editor" },
  });
  expect(user.status()).toBe(200);

  await page.goto(`/collections/${collection}`);
  await login(page, username, secret);
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Editor entry");
  await dialog.getByRole("textbox", { name: /^Summary/ }).fill("Typed by the editor");
  const created = page.waitForResponse(
    (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
  );
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  const response = await created;
  expect(response.status()).toBe(200);
  expect(response.request().postDataJSON()).toEqual({
    collection,
    title: "Editor entry",
    category: "documentation",
    summary: "Typed by the editor",
  });

  const { _key: key } = await response.json();
  const stored = await (
    await request.get(`/api/documents/${collection}/${key}`, { headers: admin })
  ).json();
  expect(Object.keys(stored).sort()).toEqual([
    "_id",
    "_key",
    "category",
    "created_at",
    "summary",
    "title",
    "updated_at",
  ]);
  expect(stored).toMatchObject({
    title: "Editor entry",
    category: "documentation",
    summary: "Typed by the editor",
  });
  await expect(page.locator(".inspector")).toContainText(key);
});
