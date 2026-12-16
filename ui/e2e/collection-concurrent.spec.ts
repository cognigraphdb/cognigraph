import { expect, login, test } from "./fixtures.ts";
import { holdNext, inspector, row, search } from "./held-requests.ts";

for (const scenario of ["same page", "forward", "retry", "stale count", "exact multiple"]) {
  test(`refresh with a concurrent writer: ${scenario}`, async ({
    page,
    request,
    collection,
    admin,
    diagnostics,
  }) => {
    const filtered = scenario !== "stale count" && scenario !== "exact multiple";
    const summary = page.locator(".pagination-summary");
    const next = page.getByRole("button", { name: "Next page", exact: true });
    const path = `/api/documents/${collection}/`;
    const edited = "row-024";
    const draft = "Moved to another page";
    await Promise.all(
      Array.from({ length: 25 }, async (_, i) => {
        const response = await request.post("/api/documents", {
          headers: admin,
          data: { collection, _key: `row-${String(i).padStart(3, "0")}`, title: `Row ${i}` },
        });
        expect(response.status()).toBe(200);
      }),
    );
    await page.goto(`/collections/${collection}`);
    await login(page);
    if (filtered) {
      await page.locator(".filters .ant-select").last().click();
      await page.locator(".ant-select-item-option-content", { hasText: /^Missing$/ }).click();
      await expect(page.locator(".pagination-summary")).toHaveText("25 of 25 on this page");
    }
    await row(page, "row-000").click();
    const deletion = await holdNext(page, "DELETE", `${path}row-000`);
    await page.getByRole("button", { name: "Delete", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
    await deletion.arrived;
    await page.keyboard.press("Escape");
    await row(page, edited).click();
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const text = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: draft });
    await editor.fill(text);

    if (scenario === "retry") {
      diagnostics.allow("GET", "/api/documents", 503);
      await page.route(
        (url) => url.pathname === "/api/documents",
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      await deletion.answer();
      await expect(page.getByRole("button", { name: "Retry collection" })).toBeVisible();
    }
    const read = await holdNext(page, "GET", "/api/documents");
    const count = await holdNext(page, "GET", "/api/collections");
    if (scenario === "retry") await page.getByRole("button", { name: "Retry collection" }).click();
    else await deletion.answer();
    await Promise.all([read.arrived, count.arrived]);
    // The server counts 24. The list will see the second writer's changes.
    await count.commit();
    const additions =
      scenario === "same page" ? [] : scenario === "exact multiple" ? ["aa"] : ["aa", "ab"];
    for (const key of additions) {
      const created = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: key, title: key },
      });
      expect(created.status()).toBe(200);
    }
    if (filtered) {
      const response = await request.patch(path + edited, {
        headers: admin,
        data: { embedding_status: "processing" },
      });
      expect(response.status()).toBe(200);
    }
    await read.answer();
    await count.answer();
    if (filtered) {
      await expect(summary).toHaveText(
        additions.length ? "0 of 1 on this page" : "23 of 24 on this page",
      );
      await expect(row(page, edited)).toHaveCount(0);
    } else {
      await expect(summary).toHaveText(
        additions.length === 2 ? "26–26 of 26 documents" : "1–25 of 25 documents",
      );
      await expect(next).toBeDisabled();
    }
    await expect(editor).toHaveValue(text);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor).toHaveCount(0);
    const stored = async (key: string) => {
      const response = await request.get(path + key, { headers: admin });
      expect(response.status()).toBe(200);
      return response.json();
    };
    expect(await stored(edited)).toMatchObject({
      _key: edited,
      title: draft,
      ...(filtered ? { embedding_status: "processing" } : {}),
    });
    for (const key of additions) expect(await stored(key)).toMatchObject({ _key: key, title: key });
    if (scenario === "stale count") {
      await page.getByRole("button", { name: "Previous page", exact: true }).click();
      await expect(row(page, "aa")).toBeVisible();
      await expect(summary).not.toContainText("of 24");
      await expect(next).toBeEnabled();
      await next.click();
      await expect(row(page, edited)).toBeVisible();
      await expect(summary).toHaveText("26–26 of 26 documents");
      await expect(next).toBeDisabled();
    }
    await page.reload();
    await expect(row(page, "row-001")).toBeVisible();
    if (additions.length === 2) await next.click();
    await row(page, edited).click();
    await expect(inspector(page)).toContainText(draft);
  });
}

test("a failed create read does not leave a full page without a continuation", async ({
  page,
  request,
  collection,
  admin,
  diagnostics,
}) => {
  await Promise.all(
    Array.from({ length: 25 }, async (_, i) => {
      const created = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: `before-${i}`, title: "Existing" },
      });
      expect(created.status()).toBe(200);
    }),
  );
  await page.goto(`/collections/${collection}`);
  await login(page);
  const summary = page.locator(".pagination-summary");
  await expect(summary).toHaveText("1–25 of 25 documents");
  const prefix = `/api/documents/${collection}/`;
  await page.route(
    (url) => url.pathname.startsWith(prefix),
    async (route) => {
      diagnostics.allow("GET", new URL(route.request().url()).pathname, 503);
      await route.fulfill({ status: 503, json: { error: "unavailable" } });
    },
    { times: 1 },
  );
  await page.getByRole("button", { name: "Create document", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Row created");
  await dialog.getByRole("button", { name: "Create document", exact: true }).click();
  await expect(page.getByText(/was created, but could not be loaded/)).toBeVisible();
  await expect(summary).toHaveText("1–25 of 26 documents");
  const next = page.getByRole("button", { name: "Next page", exact: true });
  await next.click();
  await expect(summary).toHaveText("26–26 of 26 documents");
  await expect(next).toBeDisabled();
});

test("a late status change preserves a newly edited search hit", async ({
  page,
  request,
  collection,
  admin,
}) => {
  const created = await request.post("/api/documents", {
    headers: admin,
    data: { collection, _key: "nebula", title: "Nebula" },
  });
  expect(created.status()).toBe(200);
  await page.goto(`/collections/${collection}`);
  await login(page);
  const path = `/api/documents/${collection}/nebula`;
  const change = await holdNext(page, "PATCH", path);
  const edit = page.getByRole("button", { name: "Edit", exact: true });
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  await edit.click();
  await editor.fill(
    JSON.stringify({ ...JSON.parse(await editor.inputValue()), embedding_status: "processing" }),
  );
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await change.arrived;
  await search(page, "nebula");
  await expect(edit).toBeVisible();
  await page.locator(".filters .ant-select").last().click();
  await page.locator(".ant-select-item-option-content", { hasText: /^Missing$/ }).click();
  await edit.click();
  const draft = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Retained" });
  await editor.fill(draft);
  await change.answer();
  await expect(row(page, "nebula")).toHaveCount(0);
  await expect(editor).toHaveValue(draft);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(editor).toHaveCount(0);
  const fresh = await request.get(path, { headers: admin });
  expect(await fresh.json()).toMatchObject({ title: "Retained", embedding_status: "processing" });
});

test("shrinking a search page does not keep an editor for a hit on another page", async ({
  page,
  request,
  collection,
  admin,
}) => {
  await Promise.all(
    Array.from({ length: 26 }, async (_, i) => {
      const created = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: i === 0 ? "garden" : `plant-${i}`, title: "Garden" },
      });
      expect(created.status()).toBe(200);
    }),
  );
  await page.goto(`/collections/${collection}`);
  await login(page);
  await search(page, "garden");
  const summary = page.locator(".pagination-summary");
  await expect(summary).toHaveText("1–25 of 26 retrieved");
  const resize = async (size: number) => {
    await page.locator(".pagination .ant-select").click();
    await page
      .locator(".ant-select-item-option-content", { hasText: new RegExp(`^${size}$`) })
      .click();
  };
  await resize(50);
  await expect(summary).toHaveText("1–26 of 26 retrieved");
  await page.locator(".key-button").last().click();
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  await expect(page.getByRole("textbox", { name: "Document JSON" })).toBeVisible();
  await resize(25);
  await expect(summary).toHaveText("1–25 of 26 retrieved");
  await expect(inspector(page)).toHaveCount(0);
});
