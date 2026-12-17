import { expect, login, test } from "./fixtures.ts";
import { expectRows, HeldRequest, inspector, row, search, startSave } from "./held-requests.ts";

// The POST returns only an identity. Hold the server's original GET response
// while an exact-key search makes the same document available for a write.
for (const operation of [
  "delete",
  "edit",
  "external deletion",
  "external edit",
  "refused embedding",
]) {
  test(`a delayed create read cannot undo a later ${operation} in the same visit`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const initial = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key: "0", title: "First row" },
    });
    expect(initial.status()).toBe(200);
    await page.goto(`/collections/${collection}`);
    await login(page);
    await expectRows(page, ["0"]);
    const prefix = `/api/documents/${collection}/`;
    const read = new HeldRequest();
    await page.route(
      (url) => url.pathname.startsWith(prefix),
      (route) => read.run(route),
      { times: 1 },
    );
    await page.getByRole("button", { name: "Create document", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Initial title");
    const posted = page.waitForResponse(
      (response) =>
        response.url().endsWith("/api/documents") && response.request().method() === "POST",
    );
    await dialog.getByRole("button", { name: "Create document", exact: true }).click();
    const { _key: key } = await (await posted).json();
    await read.commit();
    await expect(dialog).toHaveCount(0);
    if (operation === "external edit" || operation === "refused embedding") {
      const path = prefix + key;
      const edited = operation === "external edit";
      if (edited) {
        expect(
          (await request.patch(path, { headers: admin, data: { title: "Second title" } })).ok(),
        ).toBeTruthy();
      }
      await search(page, key);
      await expectRows(page, [key]);
      await expect(inspector(page)).toContainText(edited ? "Second title" : "Initial title");
      if (!edited) {
        diagnostics.allow("POST", "/api/documents/embed", 404);
        diagnostics.allow("GET", path, 404);
        await page.route("**/api/documents/embed", (route) =>
          route.fulfill({ status: 404, json: { error: "Document not found" } }),
        );
        expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
        const confirmed = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 404);
        await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
        await confirmed;
        await expectRows(page, []);
        await expect(inspector(page)).toHaveCount(0);
      }
      const response = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 200);
      await read.answer();
      expect((await (await response).json()).title).toBe("Initial title");
      await page.evaluate(
        () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
      );
      if (!edited) await expect(inspector(page)).toHaveCount(0);
      diagnostics.allow("GET", `${prefix}nevermatchesxyz`, 404);
      await search(page, "nevermatchesxyz");
      await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
      const fresh = await request.get(path, { headers: admin });
      if (edited) {
        await expect(inspector(page)).toContainText("Second title");
        expect((await fresh.json()).title).toBe("Second title");
      } else {
        await expect(inspector(page)).toHaveCount(0);
        expect(fresh.status()).toBe(404);
      }
      await page.reload();
      await expectRows(page, edited ? ["0", key] : ["0"]);
      if (edited) {
        await row(page, key).click();
        await expect(inspector(page)).toContainText("Second title");
      }
      return;
    }
    if (operation === "external deletion") {
      diagnostics.allow("GET", prefix + key, 404);
      expect((await request.delete(prefix + key, { headers: admin })).ok()).toBeTruthy();
      await search(page, key);
      await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
      const reply = page.waitForResponse(
        (r) => r.url().endsWith(prefix + key) && r.status() === 200,
      );
      await read.answer();
      await reply;
      await page.evaluate(
        () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
      );
      await expect(inspector(page)).toHaveCount(0);
      await expectRows(page, []);
      return;
    }
    await search(page, key);
    await expectRows(page, [key]);
    await expect(inspector(page)).toContainText("Initial title");
    const fresh = () => request.get(prefix + key, { headers: admin });
    if (operation === "delete") {
      await page.getByRole("button", { name: "Delete", exact: true }).click();
      await dialog.getByRole("button", { name: "Delete document" }).click();
      await expect(dialog).toHaveCount(0);
      expect((await fresh()).status()).toBe(404);
    } else {
      await startSave(page, "Newer title");
      // The inspector also contains the draft before PATCH returns.
      await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveCount(0);
      await expect(inspector(page)).toContainText("Newer title");
      expect(await (await fresh()).json()).toMatchObject({ title: "Newer title" });
      await search(page, "0");
      await expect(inspector(page)).toContainText("First row");
    }

    const response = page.waitForResponse(
      (reply) => reply.request().method() === "GET" && reply.url().endsWith(prefix + key),
    );
    await read.answer();
    expect((await (await response).json()).title).toBe("Initial title");
    await page.evaluate(
      () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
    );
    if (operation === "delete") {
      await expect(inspector(page)).toHaveCount(0);
      await expectRows(page, []);
    } else {
      await expect(inspector(page)).toContainText("First row");
    }
    await search(page, "");
    const keys = operation === "delete" ? ["0"] : ["0", key];
    await expectRows(page, keys);
    if (operation === "delete") {
      await expect(inspector(page)).toHaveCount(0);
    } else {
      await row(page, key).click();
      await expect(inspector(page)).toContainText("Newer title");
    }
    await page.reload();
    await expectRows(page, keys);
    if (operation === "edit") {
      await row(page, key).click();
      await expect(inspector(page)).toContainText("Newer title");
      expect(await (await fresh()).json()).toMatchObject({ title: "Newer title" });
    } else {
      expect((await fresh()).status()).toBe(404);
      await expect(inspector(page)).toContainText("First row");
    }
  });
}
