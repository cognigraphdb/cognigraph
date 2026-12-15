import type { APIRequestContext } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row, search, startSave } from "./held-requests.ts";

// A search started while a save or an embedding is under way reads the
// document before the write. Once the write is acknowledged, the search on
// screen shows what it stored, whichever of its answers are still to come.

const TEXT = "/api/search/text";

async function seed(request: APIRequestContext, admin: Record<string, string>, collection: string) {
  for (const [_key, title] of [
    ["nebula", "Nebula original"],
    ["other", "Mentions nebula"],
  ]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key, title },
    });
    expect(response.status()).toBe(200);
  }
}

test("a save acknowledged into a search started after it shows there, now and in the text result", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection);
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(inspector(page)).toContainText("Nebula original");
  const save = await holdNext(page, "PATCH", `/api/documents/${collection}/nebula`);
  const text = await holdNext(page, "POST", TEXT);
  await startSave(page, "Nebula saved");
  await save.arrived;

  await search(page, "nebula");
  await text.commit();
  // The exact-key document alone: the text result is still to come.
  await expectRows(page, ["nebula"]);
  await expect(inspector(page)).toContainText("Nebula original");
  await save.answer();
  await expect(page.getByText("Document saved through the API")).toBeVisible();
  await expect(inspector(page)).toContainText("Nebula saved");

  await text.answer();
  await expect(row(page, "other")).toBeVisible();
  await expect(inspector(page)).toContainText("Nebula saved");
  await expect(page.getByText("Nebula original")).toHaveCount(0);
  const stored = await request.get(`/api/documents/${collection}/nebula`, { headers: admin });
  expect(await stored.json()).toMatchObject({ title: "Nebula saved" });
});

test("an embedding acknowledged after a retry of the search shows in the retried result", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  await seed(request, admin, collection);
  diagnostics.allow("POST", TEXT, 503);
  await page.goto(`/collections/${collection}`);
  await login(page);
  // The first text search fails, which offers the retry.
  let failed = false;
  await page.route(
    (url) => url.pathname === TEXT,
    async (route) => {
      if (failed) return route.fallback();
      failed = true;
      await route.fulfill({ status: 503, json: { error: "synthetic failure" } });
    },
  );
  await search(page, "nebula");
  await expect(page.getByRole("button", { name: "Retry search" })).toBeVisible();

  // No provider on the disposable server: the answer is synthetic and the
  // change it stands for is made through the API, so the read-back is real.
  const embed = await holdNext(page, "POST", "/api/documents/embed", async (route) => {
    const patched = await request.patch(`/api/documents/${collection}/nebula`, {
      headers: admin,
      data: { title: "Nebula embedded" },
    });
    expect(patched.status()).toBe(200);
    return () => route.fulfill({ json: { model: "synthetic-test-model" } });
  });
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await embed.arrived;
  await page.getByRole("button", { name: "Retry search" }).click();
  await expect(row(page, "other")).toBeVisible();
  await expect(inspector(page)).toContainText("Nebula original");

  await embed.answer();
  await expect(page.getByText("Embedded through synthetic-test-model")).toBeVisible();
  await expect(inspector(page)).toContainText("Nebula embedded");
  await expect(page.getByText("Nebula original")).toHaveCount(0);
});

for (const searching of [false, true]) {
  test(`the late answer of an older save does not replace a newer one ${searching ? "in a search" : "while browsing"}`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    await seed(request, admin, collection);
    await page.goto(`/collections/${collection}`);
    await login(page);
    const first = await holdNext(page, "PATCH", `/api/documents/${collection}/nebula`);
    await startSave(page, "First save");
    await first.commit();

    // Another row, then this document again: a fresh inspector, not saving.
    if (searching) await search(page, "nebula");
    await row(page, "other").click();
    await expect(inspector(page)).toContainText("Mentions nebula");
    await row(page, "nebula").click();
    await startSave(page, "Second save");
    await expect(page.getByRole("textbox", { name: "Document JSON" })).toHaveCount(0);
    await expect(inspector(page)).toContainText("Second save");

    const answered = page.waitForResponse((response) => response.request().method() === "PATCH");
    await first.answer();
    await (await answered).finished();
    await page.evaluate(
      () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
    );
    await expect(inspector(page)).toContainText("Second save");
    await expect(page.getByText("First save")).toHaveCount(0);
    const stored = await request.get(`/api/documents/${collection}/nebula`, { headers: admin });
    expect(await stored.json()).toMatchObject({ title: "Second save" });
  });
}

test("a save acknowledged into a search of another collection leaves its same-key hit alone", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const second = `${collection}_b`;
  expect(
    (await request.post("/api/collections", { headers: admin, data: { name: second } })).status(),
  ).toBe(200);
  await seed(request, admin, collection);
  await seed(request, admin, second);
  await page.goto(`/collections/${second}`);
  await login(page);
  await page.getByRole("link", { name: "Collections", exact: true }).first().click();
  await page.getByRole("link", { name: `Open collection ${collection}`, exact: true }).click();
  await expect(inspector(page)).toContainText(`"_id": "${collection}/nebula"`);
  const save = await holdNext(page, "PATCH", `/api/documents/${collection}/nebula`);
  await startSave(page, "Nebula saved");
  await save.arrived;

  await page.evaluate(() => history.go(-2));
  await expect(page.getByRole("heading", { name: second, exact: true })).toBeVisible();
  const text = await holdNext(page, "POST", TEXT);
  await search(page, "nebula");
  await text.commit();
  await expect(inspector(page)).toContainText(`"_id": "${second}/nebula"`);
  await save.answer();
  await expect(page.getByText(`Document saved through the API in ${collection}`)).toBeVisible();
  await text.answer();
  await expect(row(page, "other")).toBeVisible();
  await expect(inspector(page)).toContainText(`"_id": "${second}/nebula"`);
  await expect(inspector(page)).toContainText("Nebula original");
  await expect(page.getByText("Nebula saved")).toHaveCount(0);
});
