import { expect, login, test } from "./fixtures.ts";
import { expectRows, HeldRequest, holdNext, inspector, row, search } from "./held-requests.ts";

const embed = "/api/documents/embed";
const generate = { name: "Generate embedding", exact: true } as const;

for (const order of [
  "search first",
  "lookup first",
  "old search",
  "deleted",
  "replaced",
] as const) {
  test(`creation and edit with a pre-existing query: ${order}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const prefix = `/api/documents/${collection}/`;
    diagnostics.allow("GET", `${prefix}signal`, 404);
    diagnostics.allow("GET", `${prefix}nevermatchesxyz`, 404);
    await page.goto(`/collections/${collection}`);
    await login(page);
    const text = await holdNext(page, "POST", "/api/search/text");
    const exact = page.waitForResponse((r) => r.url().endsWith(`${prefix}signal`));
    await search(page, "signal");
    await text.arrived;
    await exact;
    const read = new HeldRequest();
    await page.route(
      (url) => url.pathname.startsWith(prefix),
      (route) => read.run(route),
      { times: 1 },
    );
    await page.getByRole("button", { name: "Create document", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Signal original");
    const posted = page.waitForResponse(
      (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
    );
    await dialog.getByRole("button", { name: "Create document", exact: true }).click();
    const { _key: key } = await (await posted).json();
    const path = prefix + key;
    if (order === "deleted" || order === "replaced") {
      diagnostics.allow("GET", path, 404);
      await text.answer();
      await expect(inspector(page)).toContainText("Signal original");
      expect((await request.delete(path, { headers: admin })).status()).toBe(200);
      await read.commit();
      if (order === "replaced")
        expect(
          (
            await request.post("/api/documents", {
              headers: admin,
              data: { collection, _key: key, title: "New title" },
            })
          ).status(),
        ).toBe(200);
      await read.answer();
      if (order === "replaced") await expect(inspector(page)).toContainText("New title");
      else await expectRows(page, []);
      const fresh = await request.get(path, { headers: admin });
      if (order === "replaced") expect((await fresh.json()).title).toBe("New title");
      else expect(fresh.status()).toBe(404);
      return;
    }
    if (order === "old search") await text.commit();
    else await read.commit();
    expect(
      (await request.patch(path, { headers: admin, data: { title: "Signal edited" } })).status(),
    ).toBe(200);
    const notice = page.getByText("Document created through the API");
    if (order === "search first") {
      await text.answer();
      await expect(inspector(page)).toContainText("Signal edited");
      await read.answer();
      await expect(notice).toBeVisible();
    } else {
      await read.answer();
      await expect(notice).toBeVisible();
      await text.answer();
      await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
    }
    await expect(inspector(page)).toContainText("Signal edited");
    await search(page, "nevermatchesxyz");
    await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
    await expect(inspector(page)).toContainText("Signal edited");
    const sent: string[] = [];
    await page.route(`**${embed}`, (route) => {
      sent.push(route.request().postDataJSON().items[0].embedding_text);
      return route.fulfill({ json: { model: "test" } });
    });
    await page.getByRole("button", generate).click();
    await expect(page.getByText("Embedded through test")).toBeVisible();
    expect(sent).toEqual([expect.stringContaining("Signal edited")]);
    expect((await (await request.get(path, { headers: admin })).json()).title).toBe(
      "Signal edited",
    );
    await page.reload();
    await expect(inspector(page)).toContainText("Signal edited");
  });
}

for (const replacement of [false, true])
  for (const searchLast of [false, true]) {
    test(`a second search overlaps a second miss, replacement ${replacement}, search answers last ${searchLast}`, async ({
      page,
      collection,
      request,
      admin,
      diagnostics,
    }) => {
      const prefix = `/api/documents/${collection}/`,
        path = `${prefix}alpha`;
      diagnostics.allow("GET", path, 404);
      diagnostics.allow("GET", `${prefix}signal`, 404);
      const create = async (title: string) =>
        expect(
          (
            await request.post("/api/documents", {
              headers: admin,
              data: { collection, _key: "alpha", title },
            })
          ).status(),
        ).toBe(200);
      await create("Signal original");
      await page.goto(`/collections/${collection}`);
      await login(page);
      await row(page, "alpha").click();
      await page.route(`**${embed}`, (route) => route.fulfill({ json: { model: "test" } }));
      const held = await holdNext(page, "GET", path);
      await page.getByRole("button", generate).click();
      await held.arrived;
      await search(page, "alpha");
      await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
      const text = await holdNext(page, "POST", "/api/search/text");
      await search(page, "signal");
      await text.arrived;
      if (!replacement) await text.commit();
      expect((await request.delete(path, { headers: admin })).status()).toBe(200);
      await held.commit();
      const recheck = await holdNext(page, "GET", path);
      await held.answer();
      await recheck.arrived;
      if (replacement) {
        await recheck.commit();
        await create("Signal replacement");
      }
      if (searchLast) {
        await recheck.answer();
        await expect(page.getByText(/Embedded through/)).toBeVisible();
        await text.answer();
        await expect(page.locator(".pagination-summary")).toContainText(
          replacement ? "1 of 1 retrieved" : "0 of 0 retrieved",
        );
        if (replacement) await expect(inspector(page)).toContainText("Signal replacement");
        else await expectRows(page, []);
        expect((await request.get(path, { headers: admin })).status()).toBe(
          replacement ? 200 : 404,
        );
        return;
      }
      await text.answer();
      await expectRows(page, ["alpha"]);
      if (replacement) {
        await page.getByRole("button", { name: "Edit", exact: true }).click();
        await page.getByRole("textbox", { name: "Document JSON" }).fill('{"title":"Local draft"}');
      }
      await recheck.answer();
      const notice = page.getByText(/Embedded through/);
      await expect(notice).toBeVisible();
      const fresh = await request.get(path, { headers: admin });
      if (replacement) {
        await expect(notice).not.toContainText("deleted");
        await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveValue(
          '{"title":"Local draft"}',
        );
        expect((await fresh.json()).title).toBe("Signal replacement");
      } else {
        await expect(notice).toContainText("was deleted afterward");
        await expectRows(page, []);
        await expect(inspector(page)).toHaveCount(0);
        await expect(page.getByText(/JSON collection/)).toContainText("0 documents");
        expect(fresh.status()).toBe(404);
      }
      await page.reload();
      await expectRows(page, replacement ? ["alpha"] : []);
    });
  }

for (const variant of ["edit", "recreate", "failed refresh"] as const) {
  test(`conflict follows a revisited collection: ${variant}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/alpha`;
    diagnostics.allow("POST", embed, 409);
    const create = async (title: string) =>
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key: "alpha", title },
          })
        ).status(),
      ).toBe(200);
    await create("Original");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    const button = page.getByRole("button", generate);
    const sent: string[] = [];
    const post = await holdNext(page, "POST", embed, async (route) => {
      sent.push(route.request().postDataJSON().items[0].embedding_text);
      return () => route.fulfill({ status: 409, json: { error: "Update conflict" } });
    });
    await button.click();
    await post.arrived;
    await page
      .locator(".breadcrumb")
      .getByRole("link", { name: "Collections", exact: true })
      .click();
    await expect(inspector(page)).toHaveCount(0);
    await page.goBack();
    await expect(inspector(page)).toContainText("Original");
    if (variant === "edit")
      expect(
        (await request.patch(path, { headers: admin, data: { title: "Fresh" } })).status(),
      ).toBe(200);
    else {
      expect((await request.delete(path, { headers: admin })).status()).toBe(200);
      await create("Fresh");
    }
    if (variant === "failed refresh") {
      diagnostics.allow("GET", path, 503);
      await page.route(
        `**${path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    await post.answer();
    await expect(page.getByText("Update conflict")).toBeVisible();
    await page.route(`**${embed}`, (route) => {
      sent.push(route.request().postDataJSON().items[0].embedding_text);
      return route.fulfill({ json: { model: "test" } });
    });
    if (variant === "failed refresh") {
      await expect(page.getByText(/could not be loaded/)).toBeVisible();
      await button.click();
    }
    await expect(inspector(page)).toContainText("Fresh");
    expect(sent).toHaveLength(1);
    await button.click();
    await expect(page.getByText("Embedded through test")).toBeVisible();
    expect(sent).toEqual([expect.stringContaining("Original"), expect.stringContaining("Fresh")]);
    await page.reload();
    await expect(inspector(page)).toContainText("Fresh");
  });
}

// The text hit can match the read-back byte for byte while the same
// search's exact branch has already seen a deletion.
test("a later exact miss overrides a matching stale text hit", async ({
  page,
  collection,
  request,
  admin,
  diagnostics,
}) => {
  const path = `/api/documents/${collection}/alpha`;
  diagnostics.allow("GET", path, 404);
  expect(
    (
      await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: "alpha", title: "alpha signal" },
      })
    ).status(),
  ).toBe(200);
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "alpha").click();
  await page.route(`**${embed}`, (route) => route.fulfill({ json: { model: "test" } }));
  const held = await holdNext(page, "GET", path);
  await page.getByRole("button", generate).click();
  await held.commit();
  const exact = await holdNext(page, "GET", path);
  const text = await holdNext(page, "POST", "/api/search/text", async (route) => {
    const response = await route.fetch();
    expect((await response.json()).results[0].document._key).toBe("alpha");
    return () => route.fulfill({ response });
  });
  await search(page, "alpha");
  await exact.arrived;
  await text.commit();
  expect((await request.delete(path, { headers: admin })).status()).toBe(200);
  await held.answer();
  await expect(page.getByText("Embedded through test")).toBeVisible();
  await text.answer();
  await exact.answer();
  await expect(page.locator(".pagination-summary")).toContainText("0 of 0 retrieved");
  await expectRows(page, []);
  await expect(inspector(page)).toHaveCount(0);
  await expect(page.getByText(/JSON collection/)).toContainText("0 documents");
  expect((await request.get(path, { headers: admin })).status()).toBe(404);
});
