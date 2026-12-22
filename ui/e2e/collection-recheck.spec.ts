import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, row, search } from "./held-requests.ts";

const catalog = "/api/collections";
const text = "/api/search/text";
const retry = (page: Page) => page.getByRole("button", { name: "Retry search" });
const warn = (page: Page) => page.getByText(/Some rows may be out of date/);
const count = (page: Page) => page.getByText(/JSON collection/);

// The two reads span a replacement. Pause the count of one until the
// operator can edit a hit or the test can control the next pair of reads.
async function replaceDuringSearch(
  page: Page,
  request: APIRequestContext,
  headers: Record<string, string>,
  collection: string,
) {
  const path = `/api/documents/${collection}/`;
  const put = async (key: string, title: string) => {
    const result = await request.post("/api/documents", {
      headers,
      data: { collection, _key: key, title },
    });
    expect(result.status()).toBe(200);
  };
  const remove = async (key: string) =>
    expect((await request.delete(path + key, { headers })).status()).toBe(200);
  await put("alpha", "First");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(count(page)).toContainText("1 documents");
  const held = await holdNext(page, "POST", text);
  await search(page, "alpha");
  await held.arrived;
  await expectRows(page, ["alpha"]);
  await remove("alpha");
  await put("beta", "alpha second");
  const recount = await holdNext(page, "GET", catalog);
  await held.answer();
  await recount.commit();
  await expectRows(page, ["alpha", "beta"]);
  return { path, put, remove, recount };
}

for (const outcome of ["deleted", "renamed", "slow"]) {
  test(`an edited hit needing confirmation after a recheck: ${outcome}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const { path, put, remove, recount } = await replaceDuringSearch(
      page,
      request,
      admin,
      collection,
    );
    diagnostics.allow("GET", `${path}alpha`, 404);
    await row(page, "beta").click();
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const draft = '{"title":"Local draft"}';
    await editor.fill(draft);
    if (outcome === "renamed") {
      expect(
        (
          await request.patch(`${path}beta`, { headers: admin, data: { title: "Renamed" } })
        ).status(),
      ).toBe(200);
    } else {
      await remove("beta");
      await put("gamma", outcome === "slow" ? "alpha third" : "Other");
      diagnostics.allow("GET", `${path}beta`, 404);
    }
    diagnostics.allow("GET", `${path}beta`, 503);
    const held = await holdNext(
      page,
      "GET",
      `${path}beta`,
      outcome === "slow"
        ? undefined
        : async (route) => () => route.fulfill({ status: 503, json: { error: "unavailable" } }),
    );
    await recount.answer();
    await held.arrived;
    if (outcome === "slow") {
      await expect(row(page, "alpha")).toHaveCount(0);
      await expect(row(page, "gamma")).toBeVisible();
      await expect(editor).toHaveValue(draft);
      await held.answer();
      await expectRows(page, ["gamma"]);
      await expect(retry(page)).toHaveCount(0);
      return;
    }
    await held.answer();
    await expect(retry(page)).toBeVisible();
    await expect(editor).toHaveValue(draft);
    await expectRows(page, ["beta"]);
    if (outcome === "deleted") {
      await retry(page).click();
      await expectRows(page, []);
      await expect(editor).toHaveCount(0);
    } else {
      await page.getByRole("button", { name: "Cancel", exact: true }).click();
      let posts = 0;
      page.on("request", (r) => {
        if (new URL(r.url()).pathname === "/api/documents/embed") posts++;
      });
      await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
      await expect(row(page, "beta").locator("xpath=ancestor::tr")).toContainText("Renamed");
      expect(posts).toBe(0);
    }
    await expect(retry(page)).toHaveCount(0);
  });
}

for (const final of ["one", "two", "unavailable"]) {
  test(`the final count after two overlapping searches: ${final}`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const { path, put, remove, recount } = await replaceDuringSearch(
      page,
      request,
      admin,
      collection,
    );
    const again = await holdNext(page, "GET", `${path}alpha`);
    const searched = page.waitForResponse((r) => new URL(r.url()).pathname === text);
    await recount.answer();
    await again.arrived;
    await searched;
    if (final !== "two") await remove("beta");
    await put("alpha", "New");
    let reads = 0;
    page.on("request", (r) => {
      if (new URL(r.url()).pathname === catalog) reads++;
    });
    if (final === "unavailable") {
      diagnostics.allow("GET", catalog, 503);
      await page.route(
        "**/api/collections",
        (r) => r.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    await again.answer();
    await expect.poll(() => reads).toBe(1);
    await expect(count(page)).toContainText(
      final === "unavailable"
        ? "Document count unavailable"
        : final === "one"
          ? "1 documents"
          : "2 documents",
    );
    await expectRows(page, ["alpha", "beta"]);
    if (final === "two") {
      await expect(retry(page)).toHaveCount(0);
    } else {
      await expect(warn(page)).toBeVisible();
      if (final === "unavailable") {
        // A manual retry can straddle the same two replacements. A
        // second failed count still says nothing about either row.
        await remove("alpha");
        await put("beta", "alpha again");
        const exact = await holdNext(page, "GET", `${path}alpha`);
        const textRead = page.waitForResponse((r) => new URL(r.url()).pathname === text);
        await retry(page).click();
        await exact.arrived;
        await textRead;
        await remove("beta");
        await put("alpha", "Latest");
        const failed = await holdNext(
          page,
          "GET",
          catalog,
          async (route) => () => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        );
        await exact.answer();
        await failed.answer();
        await expect(warn(page)).toBeVisible();
        await expectRows(page, ["alpha", "beta"]);
        expect(reads).toBe(2);
      }
      await retry(page).click();
      await expectRows(page, ["alpha"]);
      await expect(warn(page)).toHaveCount(0);
      await expect(retry(page)).toHaveCount(0);
    }
    expect(reads).toBeLessThanOrEqual(final === "unavailable" ? 3 : 2);
  });
}

for (const delivery of ["separate", "same task", "corrected", "consistent"])
  test(`an early count after confirmation (${delivery})`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const prefix = `/api/documents/${collection}/`;
    diagnostics.allow("GET", catalog, 503);
    const put = async (_key: string, title: string) =>
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key, title },
          })
        ).status(),
      ).toBe(200);
    await put("alpha", "Original");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await expect(count(page)).toContainText("1 documents");
    const pending = await holdNext(page, "POST", text);
    await search(page, "alpha");
    await pending.arrived;
    await expectRows(page, ["alpha"]);
    expect(
      (
        await request.patch(`${prefix}alpha`, { headers: admin, data: { title: "alpha changed" } })
      ).status(),
    ).toBe(200);
    await put("beta", "alpha second");
    const conflict = await holdNext(page, "GET", `${prefix}alpha`);
    const counted = page.waitForResponse((r) => new URL(r.url()).pathname === catalog);

    // Preserve the actual responses. Delay consuming the two bodies so the
    // count can finish just before the confirmation in a single JS task.
    if (delivery !== "separate")
      await page.evaluate(
        ({ catalog, path }) => {
          const consume = Response.prototype.text;
          const waiting: Record<string, () => void> = {};
          const pair = Promise.withResolvers<void>();
          Object.assign(window, {
            releasePair: async () => {
              await pair.promise;
              waiting[catalog]?.();
              waiting[path]?.();
            },
          });
          Response.prototype.text = async function () {
            const body = await consume.call(this);
            if (!this.url) return body;
            const key = new URL(this.url).pathname;
            if ((key !== path && key !== catalog) || waiting[key]) return body;
            return new Promise<string>((resolve) => {
              waiting[key] = () => resolve(body);
              if (Object.keys(waiting).length === 2) pair.resolve();
            });
          };
        },
        { catalog, path: `${prefix}alpha` },
      );
    await pending.answer();
    await conflict.arrived;
    if (delivery !== "consistent")
      expect((await request.delete(`${prefix}beta`, { headers: admin })).status()).toBe(200);
    expect((await (await counted).json()).collections).toContainEqual(
      expect.objectContaining({ name: collection, count: delivery === "consistent" ? 2 : 1 }),
    );
    await expectRows(page, ["alpha", "beta"]);
    if (delivery === "separate")
      await page.evaluate(
        () =>
          new Promise<void>((resolve) =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
          ),
      );
    const final = page.waitForResponse((r) => r.url().endsWith(catalog));
    if (delivery === "corrected") await put("beta", "alpha second");
    else
      await page.route(
        "**/api/collections",
        (r) => r.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    await conflict.answer();
    if (delivery !== "separate")
      await page.evaluate(() =>
        (window as Window & typeof globalThis & { releasePair: () => Promise<void> }).releasePair(),
      );
    await final;
    if (delivery === "corrected") {
      await expect(count(page)).toContainText("2 documents");
      await expect(warn(page)).toHaveCount(0);
      return;
    }
    await expect(count(page)).toContainText("unavailable");
    if (delivery === "consistent") {
      await expect(warn(page)).toHaveCount(0);
      return;
    }
    await expect(warn(page)).toBeVisible();
    await retry(page).click();
    await expectRows(page, ["alpha"]);
    await expect(warn(page)).toHaveCount(0);
  });

test("a count mismatch is not carried over to another query", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const { path, put, remove, recount } = await replaceDuringSearch(
    page,
    request,
    admin,
    collection,
  );
  const again = await holdNext(page, "GET", `${path}alpha`);
  const searched = page.waitForResponse((r) => new URL(r.url()).pathname === text);
  await recount.answer();
  await again.arrived;
  await searched;
  await remove("beta");
  await put("alpha", "New");
  // Two hits against a count of one, then every later count fails.
  diagnostics.allow("GET", catalog, 503);
  await page.route("**/api/collections", (r) =>
    r.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  await again.answer();
  await expect(count(page)).toContainText("Document count unavailable");
  await expect(warn(page)).toBeVisible();

  // Another query finds two other documents. Its failed count established
  // nothing about them, and the earlier count of one is not theirs.
  await put("gamma", "zeta one");
  await put("delta", "zeta two");
  // Every search also looks its text up as a key.
  diagnostics.allow("GET", `${path}zeta`, 404);
  const failed = page.waitForResponse(
    (r) => new URL(r.url()).pathname === catalog && r.status() === 503,
  );
  await search(page, "zeta");
  await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
  await failed;
  await page.evaluate(
    () =>
      new Promise<void>((resolve) =>
        requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
      ),
  );
  await expect(count(page)).toContainText("Document count unavailable");
  await expect(warn(page)).toHaveCount(0);
});
