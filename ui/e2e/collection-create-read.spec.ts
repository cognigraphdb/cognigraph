import { expect, login, test } from "./fixtures.ts";
import { expectRows, HeldRequest, inspector, row, search, startSave } from "./held-requests.ts";

// The POST returns only an identity. Hold the server's original GET response
// while an exact-key search makes the same document available for a write.
for (const operation of ["delete", "edit"]) {
  test(`a delayed create read cannot undo a later ${operation} in the same visit`, async ({
    page,
    request,
    admin,
    collection,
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
