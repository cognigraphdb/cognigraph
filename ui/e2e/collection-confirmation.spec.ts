import { expect, login, test } from "./fixtures.ts";
import { expectRows, HeldRequest, holdNext, inspector, row, search } from "./held-requests.ts";

const embed = "/api/documents/embed";
const generate = { name: "Generate embedding", exact: true } as const;

for (const order of [
  "exact older",
  "text older",
  "miss older",
  "failed confirmation",
  "equal",
] as const) {
  test(`two answers for the same key: ${order}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/alpha`;
    const create = async (title: string) =>
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key: "alpha", title },
          })
        ).status(),
      ).toBe(200);
    await create("alpha original");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    const exact = await holdNext(page, "GET", path);
    const text = await holdNext(page, "POST", "/api/search/text");
    let reads = 0;
    page.on("request", (r) => {
      if (r.method() === "GET" && r.url().endsWith(path)) reads++;
    });
    await search(page, "alpha");
    await exact.arrived;
    await text.arrived;
    if (order === "miss older") {
      diagnostics.allow("GET", path, 404);
      expect((await request.delete(path, { headers: admin })).status()).toBe(200);
    }
    if (order === "text older") await text.commit();
    else await exact.commit();
    if (order === "miss older") await create("alpha fresh");
    else if (order !== "equal")
      expect(
        (await request.patch(path, { headers: admin, data: { title: "alpha fresh" } })).status(),
      ).toBe(200);
    const failed = order === "failed confirmation";
    if (failed) {
      diagnostics.allow("GET", path, 503);
      await page.route(
        `**${path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    await exact.answer();
    await text.answer();
    await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
    const sent: string[] = [];
    await page.route(`**${embed}`, (route) => {
      sent.push(route.request().postDataJSON().items[0].embedding_text);
      return route.fulfill({ json: { model: "test" } });
    });
    const button = page.getByRole("button", generate);
    if (failed) {
      await expect(page.getByText(/could not be loaded/)).toBeVisible();
      await button.click();
    }
    const title = order === "equal" ? "alpha original" : "alpha fresh";
    await expect(inspector(page)).toContainText(title);
    await expectRows(page, ["alpha"]);
    expect(reads).toBe(order === "equal" ? 1 : failed ? 3 : 2);
    expect(sent).toHaveLength(0);
    await button.click();
    await expect(page.getByText(/Embedded through test/)).toBeVisible();
    expect(sent).toEqual([expect.stringContaining(title)]);
    await page.reload();
    await expect(inspector(page)).toContainText(title);
  });
}

for (const mode of ["browse", "search", "replacement draft"] as const) {
  test(`late embedding refusal after navigation and unavailable refresh: ${mode}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/alpha`;
    diagnostics.allow("GET", path, 404);
    diagnostics.allow("GET", path, 503);
    diagnostics.allow("POST", embed, 404);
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
    const post = await holdNext(
      page,
      "POST",
      embed,
      async (route) => () => route.fulfill({ status: 404, json: { error: "gone" } }),
    );
    await page.getByRole("button", generate).click();
    await post.arrived;
    await page
      .locator(".breadcrumb")
      .getByRole("link", { name: "Collections", exact: true })
      .click();
    await expect(inspector(page)).toHaveCount(0);
    await page.goBack();
    await expect(inspector(page)).toContainText("Original");
    const draft = mode === "replacement draft";
    if (draft) {
      expect((await request.delete(path, { headers: admin })).status()).toBe(200);
      await post.commit();
      await create("Replacement");
    }
    if (mode !== "browse") {
      await search(page, "alpha");
      await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
    }
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    if (draft) {
      await expect(inspector(page)).toContainText("Replacement");
      await page.getByRole("button", { name: "Edit", exact: true }).click();
      await editor.fill('{"title":"Local draft"}');
    } else expect((await request.delete(path, { headers: admin })).status()).toBe(200);
    await page.route(
      `**${path}`,
      (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
      { times: draft ? 2 : 1 },
    );
    const failed = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 503);
    await post.answer();
    await failed;
    await expect(page.getByText(/No embedding was stored/)).toBeVisible();
    if (draft) {
      await expect(page.getByText(/Could not confirm/)).toBeVisible();
      await expect(editor).toHaveValue('{"title":"Local draft"}');
    } else {
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
      await expect(page.getByText(/JSON collection/)).toContainText("0 documents");
    }
    await expect(page.getByText(/was changed, but could not be loaded/)).toHaveCount(0);
    expect((await request.get(path, { headers: admin })).status()).toBe(draft ? 200 : 404);
  });
}

for (const lateCount of [false, true]) {
  test(`a search confirms recreation after deletion, stale count last: ${lateCount}`, async ({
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
    const create = async (_key: string, title: string) =>
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key, title },
          })
        ).status(),
      ).toBe(200);
    await create("alpha", "Signal original");
    if (lateCount) await create("other", "Unrelated");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    const held = await holdNext(page, "GET", path);
    await page.route(`**${embed}`, (route) => route.fulfill({ json: { model: "test" } }));
    await page.getByRole("button", generate).click();
    await held.arrived;
    const text = await holdNext(page, "POST", "/api/search/text");
    await search(page, "signal");
    await text.arrived;
    expect((await request.delete(path, { headers: admin })).status()).toBe(200);
    const count = await holdNext(page, "GET", "/api/collections");
    await held.answer();
    await count.commit();
    const heading = page.getByText(/JSON collection/);
    if (!lateCount) {
      await count.answer();
      await expect(heading).toContainText("0 documents");
    }
    await create("alpha", "Signal fresh");
    const recounted = page.waitForResponse((r) => r.url().endsWith("/api/collections"));
    await text.answer();
    await expect(inspector(page)).toContainText("Signal fresh");
    await recounted;
    if (lateCount) await count.answer();
    await expectRows(page, ["alpha"]);
    await expect(heading).toContainText(lateCount ? "2 documents" : "1 documents");
    await page.reload();
    await expect(inspector(page)).toContainText("Signal fresh");
  });
}

test("retry keeps the draft when the exact miss is disputed and confirmation fails", async ({
  page,
  collection,
  request,
  admin,
  diagnostics,
}) => {
  const path = `/api/documents/${collection}/alpha`;
  const create = async (title: string) =>
    expect(
      (
        await request.post("/api/documents", {
          headers: admin,
          data: { collection, _key: "alpha", title },
        })
      ).status(),
    ).toBe(200);
  await create("alpha original");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "alpha").click();
  diagnostics.allow("POST", "/api/search/text", 503);
  diagnostics.allow("GET", path, 404);
  diagnostics.allow("GET", path, 503);
  await page.route(
    "**/api/search/text",
    (r) => r.fulfill({ status: 503, json: { error: "unavailable" } }),
    { times: 1 },
  );
  await search(page, "alpha");
  const retry = page.getByRole("button", { name: "Retry search" });
  await expect(retry).toBeVisible();
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  await editor.fill(
    JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Local draft" }),
  );
  const exact = await holdNext(page, "GET", path);
  const text = await holdNext(page, "POST", "/api/search/text");
  await retry.click();
  await exact.arrived;
  await text.arrived;
  expect((await request.delete(path, { headers: admin })).status()).toBe(200);
  await exact.commit();
  await create("alpha fresh");
  await exact.answer();
  await page.route(`**${path}`, (r) => r.fulfill({ status: 503, json: { error: "unavailable" } }), {
    times: 1,
  });
  await text.answer();
  await expect(page.getByText(/could not be loaded/)).toBeVisible();
  await expect(retry).toBeHidden();
  await expectRows(page, ["alpha"]);
  await expect(editor).toHaveValue(/Local draft/);
  expect((await (await request.get(path, { headers: admin })).json()).title).toBe("alpha fresh");
});

for (const early of [false, true])
  test(`older creation read and conflicting search, creation first: ${early}`, async ({
    page,
    collection,
    request,
    admin,
  }) => {
    const prefix = `/api/documents/${collection}/`;
    await page.goto(`/collections/${collection}`);
    await login(page);
    const first = new HeldRequest();
    await page.route(
      (url) => url.pathname.startsWith(prefix),
      (route) => first.run(route),
      { times: 1 },
    );
    await page.getByRole("button", { name: "Create document", exact: true }).click();
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("textbox", { name: "Title", exact: true }).fill("Signal original");
    const created = page.waitForResponse(
      (r) => r.url().endsWith("/api/documents") && r.request().method() === "POST",
    );
    await dialog.getByRole("button", { name: "Create document", exact: true }).click();
    const key = (await (await created).json())._key;
    const path = prefix + key;
    await first.commit();
    const text = await holdNext(page, "POST", "/api/search/text");
    const exact = await holdNext(page, "GET", path);
    await search(page, key);
    await text.arrived;
    await exact.commit();
    const title = `Fresh ${key}`;
    expect((await request.patch(path, { headers: admin, data: { title } })).status()).toBe(200);
    // Watched from before the answer that raises it: a notice closes by itself.
    const notice = expect(page.getByText("Document created through the API")).toBeVisible();
    if (early) await first.answer();
    await exact.answer();
    await text.answer();
    await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
    if (!early) await first.answer();
    await notice;
    await expect(inspector(page)).toContainText(title);
    await expectRows(page, [key]);
    const sent: string[] = [];
    await page.route(`**${embed}`, (route) => {
      sent.push(route.request().postDataJSON().items[0].embedding_text);
      return route.fulfill({ json: { model: "test" } });
    });
    await page.getByRole("button", generate).click();
    await expect(page.getByText(/Embedded through test/)).toBeVisible();
    expect(sent).toEqual([expect.stringContaining(title)]);
  });
