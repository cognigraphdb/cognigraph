import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, row, search } from "./held-requests.ts";

const embed = "/api/documents/embed";
const generate = (page: Page) =>
  page.getByRole("button", { name: "Generate embedding", exact: true });

function documents(
  request: APIRequestContext,
  headers: Record<string, string>,
  collection: string,
  created_at?: string,
) {
  const path = `/api/documents/${collection}/alpha`;
  return {
    path,
    async create(title: string, key = "alpha") {
      const response = await request.post("/api/documents", {
        headers,
        data: { collection, _key: key, title, created_at },
      });
      expect(response.status()).toBe(200);
    },
    async remove() {
      expect((await request.delete(path, { headers })).status()).toBe(200);
    },
    read: () => request.get(path, { headers }),
  };
}

// A reconnect can start before embedding but dispatch another request to
// locate the selected document only after a different writer recreated it.
for (const [status, delayed, reusedStamp] of [
  [404, false],
  [503, false],
  [200, false],
  [404, true],
  [503, true],
  [404, false, true],
] as const) {
  test(`reconnect via ${delayed ? "list" : "exact read"} finds a replacement before the delayed embedding lookup returns ${status}${reusedStamp ? " with shared creation stamp and failed recheck" : ""}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const alpha = documents(
      request,
      admin,
      collection,
      reusedStamp ? "2025-01-02T03:04:05Z" : undefined,
    );
    await alpha.create("First title");
    await alpha.create("Kept title", "beta");
    await page.clock.install();
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();

    const health = (url: URL) => url.pathname === "/health";
    await page.route(health, (route) => route.abort("aborted"));
    await page.clock.fastForward(15_500);
    await expect(page.locator(".top-health")).toHaveText("Offline");
    await alpha.remove();
    await page.unroute(health);

    const list = await holdNext(page, "GET", "/api/documents");
    await page.getByRole("button", { name: "Check connection", exact: true }).click();
    if (delayed) await list.arrived;
    else await list.commit();
    await expect(page.locator(".top-health")).toHaveText("Healthy");

    diagnostics.allow("POST", embed, 404);
    await page.route(`**${embed}`, (route) =>
      route.fulfill({ status: 404, json: { error: "Document not found" } }),
    );
    if (status !== 200) diagnostics.allow("GET", alpha.path, status);
    if (status === 200) await alpha.create("Intermediate title");
    const held = await holdNext(
      page,
      "GET",
      alpha.path,
      status === 503
        ? async (route) => () => route.fulfill({ status, json: { error: "unavailable" } })
        : undefined,
    );
    await generate(page).click();
    await held.commit();
    if (status === 200) await alpha.remove();
    await alpha.create("Second title");
    await list.answer();
    await expectRows(page, delayed ? ["alpha", "beta"] : ["beta"]);
    await expect(inspector(page)).toContainText("Second title");
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const draft = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Local edit" });
    await editor.fill(draft);
    const old = page.waitForResponse((r) => r.url().endsWith(alpha.path) && r.status() === status);
    if (reusedStamp) {
      diagnostics.allow("GET", alpha.path, 503);
      await page.route(
        `**${alpha.path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    await held.answer();
    await old;
    await expect(generate(page)).toBeDisabled();
    // The completed refusal refreshes the page containing both rows again.
    await expectRows(page, ["alpha", "beta"]);
    await expect(inspector(page).locator(".key-block strong")).toHaveText("alpha");
    expect((await (await alpha.read()).json()).title).toBe("Second title");
    await expect(editor).toHaveValue(draft);
    await page.getByRole("button", { name: "Save", exact: true }).press("Enter");
    await expect(editor).toHaveCount(0);
    expect((await (await alpha.read()).json()).title).toBe("Local edit");
    await page.reload();
    await expect(inspector(page)).toContainText("Local edit");
  });
}

for (const failures of [1, 2])
  test(`a search hit before deletion cannot override a refusal with ${failures} failed reads`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const alpha = documents(request, admin, collection);
    await alpha.create("First title");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    diagnostics.allow("POST", embed, 404);
    diagnostics.allow("GET", alpha.path, 503);
    diagnostics.allow("GET", alpha.path, 404);
    const post = await holdNext(
      page,
      "POST",
      embed,
      async (route) => () => route.fulfill({ status: 404, json: { error: "Document not found" } }),
    );
    await generate(page).click();
    await post.arrived;
    await search(page, "alpha");
    await expect(page.locator(".pagination-summary")).toContainText("1 of 1 retrieved");
    await expect(inspector(page)).toContainText("First title");
    await alpha.remove();
    await page.route(
      `**${alpha.path}`,
      (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
      { times: failures },
    );
    await post.answer();
    await expect(page.getByText(/No embedding was stored/)).toBeVisible();
    await expectRows(page, []);
    await expect(inspector(page)).toHaveCount(0);
    expect((await alpha.read()).status()).toBe(404);
  });

for (const [observed, recheckFails] of [
  ["original", false],
  ["edit", false],
  ["edit", true],
  ["missing", false],
  ["replacement", false],
  ["deleted", false],
  ["original", true],
  ["replacement", true],
  ["deleted", true],
] as const) {
  test(`embedding read-back overlaps a search for the ${observed} document${recheckFails ? " with failed recheck" : ""}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const alpha = documents(request, admin, collection);
    await alpha.create("First title");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    diagnostics.allow("GET", alpha.path, 404);
    await page.route(`**${embed}`, (route) => route.fulfill({ json: { model: "test" } }));
    const held = await holdNext(page, "GET", alpha.path);
    await generate(page).click();
    await held.arrived;
    // Order the actual read, independently from delivery of the response.
    const before = observed === "original" || observed === "edit";
    if (observed === "deleted") {
      await held.commit();
      await alpha.remove();
    } else if (!before) {
      await alpha.remove();
      await held.commit();
    }
    if (observed === "replacement") await alpha.create("Second title");
    if (observed === "edit") {
      const change = await request.patch(alpha.path, {
        headers: admin,
        data: { title: "Second title" },
      });
      expect(change.status()).toBe(200);
    }
    const absent = observed === "deleted" || observed === "missing";
    await search(page, "alpha");
    await expect(page.locator(".pagination-summary")).toContainText(
      absent ? "0 of 0 retrieved" : "1 of 1 retrieved",
    );
    if (!absent)
      await expect(inspector(page)).toContainText(
        observed === "original" ? "First title" : "Second title",
      );
    if (before) await alpha.remove();
    if (recheckFails) {
      await held.commit();
      diagnostics.allow("GET", alpha.path, 503);
      await page.route(
        `**${alpha.path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    await held.answer();
    const notice = page.getByText(/Embedded through test/);
    await expect(notice).toBeVisible();
    if (observed === "replacement") {
      await expect(notice).not.toContainText("deleted");
      await expect(inspector(page)).toContainText("Second title");
      await expect(page.getByRole("button", { name: "Edit", exact: true })).toBeEnabled();
      expect((await alpha.read()).status()).toBe(200);
    } else if (observed === "edit" && recheckFails) {
      // An edited copy shares the creation time of the original, as a
      // replacement can. A failed recheck leaves it unconfirmed, not deleted.
      await expect(notice).not.toContainText("deleted");
      await expect(page.getByText(/Could not confirm the current version of alpha/)).toBeVisible();
      await expect(inspector(page)).toContainText("Second title");
      // Generate reads it first, and that read finds the deletion.
      await generate(page).click();
      await expect(
        page.getByText("Refreshing the document. Review it before generating its embedding."),
      ).toBeVisible();
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
      expect((await alpha.read()).status()).toBe(404);
    } else {
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
      await expect(notice).toContainText("Document alpha was deleted afterward");
      await expect(page.getByText(/JSON collection/)).toContainText("0 documents");
      expect((await alpha.read()).status()).toBe(404);
    }
  });
}

for (const scenario of ["conflict", "refusal with replacement", "refusal without replacement"]) {
  test(`${scenario} invalidates an older acknowledged edit`, async ({
    page,
    request,
    collection,
    admin,
    diagnostics,
  }) => {
    const alpha = documents(request, admin, collection);
    await alpha.create("Original");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    const conflict = scenario === "conflict";
    const replaced = scenario !== "refusal without replacement";
    const status = conflict ? 409 : 404;
    diagnostics.allow("POST", embed, status);
    if (!conflict) diagnostics.allow("GET", alpha.path, 404);
    const post = await holdNext(
      page,
      "POST",
      embed,
      async (route) => () =>
        route.fulfill({
          status,
          json: { error: conflict ? "Document changed while embedding" : "Document not found" },
        }),
    );
    await generate(page).click();
    await post.arrived;
    const patch = await holdNext(page, "PATCH", alpha.path);
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const draft = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Local edit" });
    await editor.fill(draft);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await patch.commit();
    await alpha.remove();
    if (conflict) {
      await alpha.create("Replacement");
      await post.answer();
      await expect(generate(page)).toBeDisabled();
    } else {
      const missing = await holdNext(page, "GET", alpha.path);
      await post.answer();
      await missing.commit();
      if (replaced) await alpha.create("Replacement");
      const fresh = page.waitForResponse(
        (r) => new URL(r.url()).pathname === "/api/documents" && r.request().method() === "GET",
      );
      await missing.answer();
      await fresh;
      if (replaced) await expect(inspector(page)).toContainText("Replacement");
      else await expectRows(page, []);
    }
    await patch.answer();
    await expect(page.getByText("Document saved through the API")).toBeVisible();
    await expect(editor).toHaveCount(0);
    if (replaced) {
      expect((await (await alpha.read()).json()).title).toBe("Replacement");
      await expect(inspector(page)).toContainText("Replacement");
    } else {
      expect((await alpha.read()).status()).toBe(404);
      await expectRows(page, []);
      await expect(inspector(page)).toHaveCount(0);
    }
  });
}
test("a conflicting embedding leaves the replacement draft intact", async ({
  page,
  collection,
  request,
  admin,
  diagnostics,
}) => {
  const alpha = documents(request, admin, collection);
  await alpha.create("Original");
  await page.goto(`/collections/${collection}`);
  await login(page);
  await row(page, "alpha").click();
  diagnostics.allow("POST", embed, 409);
  const post = await holdNext(
    page,
    "POST",
    embed,
    async (route) => () =>
      route.fulfill({ status: 409, json: { error: "Document changed while embedding" } }),
  );
  await generate(page).click();
  await post.arrived;
  await alpha.remove();
  await alpha.create("Replacement");
  await search(page, "alpha");
  await expect(inspector(page)).toContainText("Replacement");
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: "Local edit" });
  await editor.fill(draft);
  await post.answer();
  await expect(page.getByText("Document changed while embedding")).toBeVisible();
  await expect(page.getByText(/Embedded through/)).toHaveCount(0);
  await expect(editor).toHaveValue(draft);
  expect((await (await alpha.read()).json()).title).toBe("Replacement");
});

for (const failRefresh of [false, true]) {
  test(`an embedding retry uses fresh input after conflict${failRefresh ? " and unavailable refresh" : ""}`, async ({
    page,
    collection,
    request,
    admin,
    diagnostics,
  }) => {
    const alpha = documents(request, admin, collection);
    await alpha.create("Original");
    await page.goto(`/collections/${collection}`);
    await login(page);
    await row(page, "alpha").click();
    diagnostics.allow("POST", embed, 409);
    const sent: string[] = [];
    await page.route(`**${embed}`, async (route) => {
      sent.push(route.request().postDataJSON().items[0].embedding_text);
      if (sent.length === 1) {
        await alpha.remove();
        await alpha.create("Replacement");
        await route.fulfill({ status: 409, json: { error: "Document changed while embedding" } });
      } else await route.fulfill({ json: { model: "test" } });
    });
    if (failRefresh) {
      diagnostics.allow("GET", alpha.path, 503);
      await page.route(
        `**${alpha.path}`,
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
    }
    await generate(page).click();
    await expect(page.getByText("Document changed while embedding")).toBeVisible();
    if (failRefresh) {
      await expect(generate(page)).toBeEnabled();
      await generate(page).click();
    }
    await expect(inspector(page)).toContainText("Replacement");
    expect(sent).toHaveLength(1);
    await generate(page).click();
    await expect(page.getByText("Embedded through test")).toBeVisible();
    expect(sent).toHaveLength(2);
    expect(sent[1]).toContain("Replacement");
    expect(sent[1]).not.toContain("Original");
  });
}
