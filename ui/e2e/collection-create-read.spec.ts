import type { Route } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import {
  expectRows,
  HeldRequest,
  holdNext,
  inspector,
  row,
  search,
  startSave,
} from "./held-requests.ts";

// The POST returns only an identity. Hold the server's original GET response
// while an exact-key search makes the same document available for a write.
for (const operation of [
  "delete",
  "edit",
  "external deletion",
  "external deletion with failed recheck",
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
    if (operation.startsWith("external deletion")) {
      diagnostics.allow("GET", prefix + key, 404);
      expect((await request.delete(prefix + key, { headers: admin })).ok()).toBeTruthy();
      await search(page, key);
      await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
      const failed = operation.endsWith("failed recheck");
      const unavailable = failed
        ? page.waitForResponse((r) => r.url().endsWith(prefix + key) && r.status() === 503)
        : undefined;
      if (failed) {
        diagnostics.allow("GET", prefix + key, 503);
        await page.route(
          (url) => url.pathname === prefix + key,
          (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
          { times: 1 },
        );
      }
      const reply = page.waitForResponse(
        (r) => r.url().endsWith(prefix + key) && r.status() === 200,
      );
      await read.answer();
      await reply;
      if (unavailable) {
        await unavailable;
        // Check before the extra warning has time to expire.
        await expect(page.getByText(/was deleted after creation/)).toBeVisible();
        expect(await page.getByText(/could not be loaded/).count()).toBe(0);
      }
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

// What the console says when the read of a new document fails depends on
// what else it knows by then. A search that found the document gone leaves
// only the deletion notice. A search that showed another version, whose
// recheck then fails, says the new document could not be loaded. So does a
// recheck that fails after a later search found the key stored again.
for (const seen of ["deleted", "edited", "recreated"]) {
  test(`a failed read of a creation a search showed ${seen} says only what is known`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    await page.goto(`/collections/${collection}`);
    await login(page);
    const prefix = `/api/documents/${collection}/`;
    const unavailable = (route: Route) =>
      route.fulfill({ status: 503, json: { error: "unavailable" } });
    const read = new HeldRequest();
    await page.route(
      (url) => url.pathname.startsWith(prefix),
      // The first read of a creation found deleted fails by itself.
      (route) =>
        read.run(route, seen === "deleted" ? async (r) => () => unavailable(r) : undefined),
      { times: 1 },
    );
    await page.getByRole("button", { name: "Create document", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Initial title");
    const posted = page.waitForResponse(
      (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
    );
    await dialog.getByRole("button", { name: "Create document", exact: true }).click();
    const { _key: key } = await (await posted).json();
    const path = prefix + key;
    await read.commit();
    await expect(dialog).toHaveCount(0);
    diagnostics.allow("GET", path, 503);
    const failed = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 503);
    const notLoaded = page.getByText(/was created, but could not be loaded/);
    const deleted = page.getByText(/was deleted after creation/);

    if (seen === "deleted") {
      diagnostics.allow("GET", path, 404);
      expect((await request.delete(path, { headers: admin })).ok()).toBe(true);
      await search(page, key);
      await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
      await read.answer();
      await failed;
      await expect(deleted).toBeVisible();
      // Checked while a second notice would still be on screen.
      expect(await notLoaded.count()).toBe(0);
      await expect(inspector(page)).toHaveCount(0);
      return;
    }
    if (seen === "recreated") {
      diagnostics.allow("GET", path, 404);
      diagnostics.allow("GET", `${prefix}Replacement`, 404);
      expect((await request.delete(path, { headers: admin })).ok()).toBe(true);
      await search(page, key);
      await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
      // The held read answers with the deleted copy. The read made to
      // settle that waits while another writer stores the key again and a
      // new search shows it, then fails.
      const recheck = await holdNext(page, "GET", path, async (r) => () => unavailable(r));
      await read.answer();
      await recheck.arrived;
      const stored = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: key, title: "Replacement" },
      });
      expect(stored.ok()).toBe(true);
      await search(page, "Replacement");
      await expectRows(page, [key]);
      await recheck.answer();
      await failed;
      await expect(notLoaded).toBeVisible();
      expect(await deleted.count()).toBe(0);
      await expect(inspector(page)).toContainText("Replacement");
      return;
    }
    expect(
      (await request.patch(path, { headers: admin, data: { title: "Second title" } })).ok(),
    ).toBe(true);
    await search(page, key);
    await expectRows(page, [key]);
    await expect(inspector(page)).toContainText("Second title");
    // The held read answers with the first title; the read made to settle
    // the disagreement fails.
    await page.route((url) => url.pathname === path, unavailable, { times: 1 });
    await read.answer();
    await failed;
    await expect(notLoaded).toBeVisible();
    expect(await deleted.count()).toBe(0);
    await expect(inspector(page)).toContainText("Second title");
    await expect(inspector(page)).not.toContainText("Initial title");
  });
}
