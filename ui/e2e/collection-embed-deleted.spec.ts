import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row, search, startSave } from "./held-requests.ts";

// The browser suite runs without an embedding provider, so the test answers
// for the embed route, the way the server does for a key that is gone.
test("embedding a document deleted meanwhile says so and does not bring it back", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  for (const _key of ["deleted", "kept"]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key, title: _key },
    });
    expect(response.status()).toBe(200);
  }
  const path = `/api/documents/${collection}/deleted`;
  diagnostics.allow("POST", "/api/documents/embed", 404);
  diagnostics.allow("GET", path, 404);
  let sent: Record<string, unknown> = {};
  const embed = await holdNext(page, "POST", "/api/documents/embed", async (route) => {
    sent = route.request().postDataJSON();
    const stored = await request.get(path, { headers: admin });
    const status = stored.status();
    return () => route.fulfill({ status, json: { error: `Document not found: ${path}` } });
  });
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "deleted").click();
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await embed.arrived;
  const deletion = await request.delete(path, { headers: admin });
  expect(deletion.status()).toBe(200);
  await embed.answer();
  await expect(
    page.getByText("Document deleted was deleted meanwhile. No embedding was stored."),
  ).toBeVisible();
  expect(sent).toMatchObject({ update: true, items: [{ _key: "deleted" }] });
  expect(sent).not.toHaveProperty("upsert");
  await expectRows(page, ["kept"]);
  await expect(inspector(page).locator(".key-block strong")).not.toHaveText("deleted");
  expect((await request.get(path, { headers: admin })).status()).toBe(404);
});

for (const mode of ["search", "browse", "recreated"]) {
  test(`embedding refusal with a later read in ${mode}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const key = "deleted",
      path = `/api/documents/${collection}/${key}`;
    const create = async (title: string) =>
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key: key, title },
          })
        ).ok(),
      ).toBeTruthy();
    await create("Initial title");
    await page.goto(`/collections/${collection}`);
    await login(page);
    if (mode !== "browse") {
      await search(page, key);
      await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
    }
    await expectRows(page, [key]);
    await row(page, key).click();
    diagnostics.allow("POST", "/api/documents/embed", 404);
    await page.route("**/api/documents/embed", async (route) => {
      if (mode === "recreated") await create("New title");
      await route.fulfill({ status: 404, json: { error: "Document not found" } });
    });
    expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
    if (mode !== "recreated") {
      diagnostics.allow("GET", path, 503);
      await page.route(
        `**${path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    const check = page.waitForResponse(
      (r) => r.url().endsWith(path) && r.request().method() === "GET",
    );
    await page.getByRole("button", { name: "Generate embedding", exact: true }).press("Enter");
    expect((await check).status()).toBe(mode === "recreated" ? 200 : 503);
    await expect(page.getByText(/No embedding was stored/)).toBeVisible();
    const fresh = await request.get(path, { headers: admin });
    if (mode === "recreated") {
      await expect(inspector(page)).toContainText("New title");
      expect((await fresh.json()).title).toBe("New title");
    } else {
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
      await expect(page.getByText(/was changed, but could not be loaded/)).toHaveCount(0);
      expect(fresh.status()).toBe(404);
    }
    await page.reload();
    await expectRows(page, mode === "recreated" ? [key] : []);
  });
}

test("a delayed refresh failure cannot remove a recreation found in search", async ({
  page,
  collection,
  request,
  admin,
  diagnostics,
}) => {
  const key = "reused";
  const path = `/api/documents/${collection}/${key}`;
  const create = async (title: string) =>
    expect(
      (
        await request.post("/api/documents", {
          headers: admin,
          data: { collection, _key: key, title },
        })
      ).ok(),
    ).toBeTruthy();
  await create("First title");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, key).click();
  diagnostics.allow("POST", "/api/documents/embed", 404);
  diagnostics.allow("GET", path, 503);
  await page.route("**/api/documents/embed", (route) =>
    route.fulfill({ status: 404, json: { error: "Document not found" } }),
  );
  const held = await holdNext(
    page,
    "GET",
    path,
    async (route) => () => route.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await held.arrived;
  await create("Second title");
  await search(page, key);
  await expect(inspector(page)).toContainText("Second title");
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Local edit" });
  await editor.fill(draft);
  const response = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 503);
  await held.answer();
  await response;
  await page.evaluate(
    () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
  );
  await expect(editor).toHaveValue(draft);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(editor).toHaveCount(0);
  expect((await (await request.get(path, { headers: admin })).json()).title).toBe("Local edit");
  await page.reload();
  await expect(inspector(page)).toContainText("Local edit");
});

for (const mode of ["success", "refused"])
  test(`${mode} delayed answer keeps recreated draft`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const key = "reused",
      path = `/api/documents/${collection}/${key}`;
    const create = async (title: string) =>
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key: key, title },
          })
        ).ok(),
      ).toBeTruthy();
    await create("First title");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, key).click();
    const refused = mode === "refused";
    if (refused) diagnostics.allow("POST", "/api/documents/embed", 404);
    diagnostics.allow("GET", path, refused ? 503 : 404);
    const post = await holdNext(
      page,
      "POST",
      "/api/documents/embed",
      async (route) => () =>
        route.fulfill(
          refused
            ? { status: 404, json: { error: "Document not found" } }
            : { status: 200, json: { model: "test" } },
        ),
    );
    await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
    await post.arrived;
    expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
    await post.commit();
    const missing = refused ? null : await holdNext(page, "GET", path);
    if (missing) {
      await post.answer();
      await missing.commit();
    }
    await create("Second title");
    await search(page, key);
    await expect(inspector(page)).toContainText("Second title");
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const draft = JSON.stringify({
      ...JSON.parse(await editor.inputValue()),
      title: "Local edit",
    });
    await editor.fill(draft);
    await expect(editor).toHaveValue(draft);
    const response = page.waitForResponse(
      (r) => r.url().endsWith(path) && r.status() === (refused ? 503 : 404),
    );
    if (missing) {
      await missing.answer();
    } else {
      await page.route(
        `**${path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      await post.answer();
    }
    await response;
    await page.evaluate(
      () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
    );

    await expect(editor).toHaveValue(draft);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor).toHaveCount(0);
    expect((await (await request.get(path, { headers: admin })).json()).title).toBe("Local edit");
    await page.reload();
    await expect(inspector(page)).toContainText("Local edit");
  });
test("save other row cannot mask confirmed absence", async ({
  page,
  collection,
  request,
  admin,
  diagnostics,
}) => {
  const path = `/api/documents/${collection}/alpha`;
  diagnostics.allow("GET", `/api/documents/${collection}/common`, 404);
  for (const _key of ["alpha", "beta"])
    expect(
      (
        await request.post("/api/documents", {
          headers: admin,
          data: { collection, _key, title: `Common ${_key}` },
        })
      ).ok(),
    ).toBeTruthy();
  await page.goto(`/collections/${collection}`);
  await login(page);
  await search(page, "common");
  await expect(page.locator(".pagination-summary")).toContainText("2 of 2 retrieved");
  await expectRows(page, ["alpha", "beta"]);
  await row(page, "alpha").click();
  diagnostics.allow("POST", "/api/documents/embed", 404);
  diagnostics.allow("GET", path, 404);
  await page.route("**/api/documents/embed", (route) =>
    route.fulfill({ status: 404, json: { error: "Document not found" } }),
  );
  expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
  const missing = await holdNext(page, "GET", path);
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await missing.commit();
  await row(page, "beta").click();
  await startSave(page, "Common updated");
  await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveCount(0);
  await expect(inspector(page)).toContainText("Common updated");
  const response = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 404);
  await missing.answer();
  await response;
  await page.evaluate(
    () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))),
  );

  await expectRows(page, ["beta"]);
  expect((await request.get(path, { headers: admin })).status()).toBe(404);
  await page.reload();
  await expectRows(page, ["beta"]);
});

for (const source of ["older retry", "cached off-page row"]) {
  test(`${source} cannot mask a confirmed deletion`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/alpha`;
    const retry = source === "older retry";
    for (const _key of ["alpha", "beta"]) {
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key, title: `Alpha ${_key}` },
          })
        ).ok(),
      ).toBeTruthy();
    }
    diagnostics.allow("GET", path, 404);
    if (!retry) await page.clock.install();
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    let text: Awaited<ReturnType<typeof holdNext>> | undefined;
    if (retry) {
      diagnostics.allow("POST", "/api/search/text", 503);
      await page.route(
        "**/api/search/text",
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      await search(page, "alpha");
      const button = page.getByRole("button", { name: "Retry search" });
      await expect(button).toBeVisible();
      text = await holdNext(page, "POST", "/api/search/text");
      const exact = page.waitForResponse((response) => response.url().endsWith(path));
      await button.click();
      expect((await exact).status()).toBe(200);
      await text.commit();
    }
    const embed = await holdNext(
      page,
      "POST",
      "/api/documents/embed",
      async (route) => () => route.fulfill({ json: { model: "test" } }),
    );
    await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
    await embed.arrived;
    expect((await request.delete(path, { headers: admin })).ok()).toBeTruthy();
    const missing = await holdNext(page, "GET", path);
    await embed.answer();
    await missing.commit();
    if (text) {
      await text.answer();
      await expect(row(page, "beta")).toBeVisible();
    } else {
      const health = (url: URL) => url.pathname === "/health";
      await page.route(health, (route) => route.abort("aborted"));
      await page.clock.fastForward(15_500);
      await expect(page.locator(".top-health")).toHaveText("Offline");
      await page.unroute(health);
      diagnostics.allow("GET", path, 503);
      await page.route(
        `**${path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      await page.getByRole("button", { name: "Check connection", exact: true }).click();
      await expectRows(page, ["beta"]);
    }
    await expect(inspector(page)).toContainText("Alpha alpha");
    await missing.answer();
    await expectRows(page, ["beta"]);
    await expect(inspector(page)).not.toContainText("Alpha alpha");
    expect((await request.get(path, { headers: admin })).status()).toBe(404);
  });
}
