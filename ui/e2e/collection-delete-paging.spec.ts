import type { APIRequestContext, Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";
import { holdNext, inspector, row } from "./held-requests.ts";

// After a confirmed deletion the page is read again from the server, so the
// row that moves up from the next page is shown and every remaining key can
// still be browsed; an emptied last page steps back.

async function seed(
  request: APIRequestContext,
  admin: Record<string, string>,
  collection: string,
  count: number,
) {
  for (let start = 0; start < count; start += 25) {
    await Promise.all(
      Array.from({ length: Math.min(25, count - start) }, async (_, offset) => {
        const index = start + offset;
        const response = await request.post("/api/documents", {
          headers: admin,
          data: {
            collection,
            _key: `row-${String(index).padStart(3, "0")}`,
            title: `Row ${index}`,
          },
        });
        expect(response.status()).toBe(200);
      }),
    );
  }
}

/** The collection's keys in the server's own list order. */
async function serverKeys(
  request: APIRequestContext,
  admin: Record<string, string>,
  collection: string,
) {
  const response = await request.get(`/api/documents?collection=${collection}&limit=1000`, {
    headers: admin,
  });
  expect(response.status()).toBe(200);
  return ((await response.json()).results as { _key: string }[]).map((row) => row._key);
}

const keysOnPage = (page: Page) => page.locator(".key-button").allTextContents();

for (const [count, removed, dismiss, retry] of [
  [26, "row-000", "back"],
  [26, "row-025", "back"],
  [27, "row-000", "button"],
  [27, "row-000", "escape"],
  [26, "row-000", "button", true],
  [26, "row-000", "escape", true],
  [27, "row-000", "button", true],
  [27, "row-000", "escape", true],
] as const) {
  test(`a late delete of ${removed} among ${count} after ${dismiss}${retry ? " and retry" : ""} keeps drafts on their own key`, async ({
    page,
    request,
    collection,
    admin,
    diagnostics,
  }) => {
    await seed(request, admin, collection, count);
    const path = `/api/documents/${collection}/`;
    const edited = "row-025";
    const draft = "Still editing the last row";
    diagnostics.allow("GET", path + removed, 404);
    await page.goto("/collections");
    await login(page);
    const open = page.getByRole("link", { name: `Open collection ${collection}`, exact: true });
    await open.click();
    if (removed === edited) await goToPage(page, 2);
    await row(page, removed).click();
    const deletion = await holdNext(page, "DELETE", path + removed);
    await page.getByRole("button", { name: "Delete", exact: true }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Delete document" }).click();
    await deletion.arrived;

    if (dismiss === "back") {
      await page.goBack();
      await open.click();
    } else {
      const dialog = page.getByRole("dialog");
      if (dismiss === "button") await dialog.getByRole("button", { name: "Dismiss" }).click();
      else await page.keyboard.press("Escape");
      await expect(dialog).toHaveCount(0);
    }
    await goToPage(page, 2);
    await row(page, edited).click();
    await page.getByRole("button", { name: "Edit", exact: true }).click();
    const editor = page.getByRole("textbox", { name: "Document JSON" });
    const text = JSON.stringify({ ...JSON.parse(await editor.inputValue()), title: draft });
    await editor.fill(text);
    const offsets: string[] = [];
    page.on("request", (req) => {
      const url = new URL(req.url());
      if (url.pathname === "/api/documents" && url.searchParams.get("collection") === collection) {
        offsets.push(url.searchParams.get("offset") ?? "");
      }
    });
    if (retry) {
      diagnostics.allow("GET", "/api/documents", 503);
      await page.route(
        (url) => url.pathname === "/api/documents" && url.searchParams.get("offset") === "0",
        (route) => route.fulfill({ status: 503, json: { error: "page unavailable" } }),
        { times: 1 },
      );
    }
    await deletion.answer();
    if (retry && count === 27) {
      // Page two was read. Only the look for the draft on page one failed.
      await expect(page.locator(".pagination-summary")).toHaveText("26–26 of 26 documents");
      expect(await keysOnPage(page)).toEqual(["row-026"]);
      await expect(page.getByRole("button", { name: "Retry collection" })).toHaveCount(0);
      expect(offsets).toEqual(["25", "0"]);
    } else if (retry) {
      const button = page.getByRole("button", { name: "Retry collection" });
      await expect(button).toBeVisible();
      await expect(editor).toHaveValue(text);
      await button.click();
      await expect(button).toHaveCount(0);
    }
    if (!(retry && count === 27)) {
      await expect(page.locator(".pagination-summary")).toHaveText(
        `1–25 of ${count - 1} documents`,
      );
      expect(await keysOnPage(page)).toEqual(
        (await serverKeys(request, admin, collection)).slice(0, 25),
      );
      expect(offsets).toEqual(retry ? ["25", "0", "25", "0"] : ["25", "0"]);
    }
    expect((await request.get(path + removed, { headers: admin })).status()).toBe(404);
    if (removed === edited) {
      await expect(editor).toHaveCount(0);
      await expect(inspector(page)).toContainText("row-000");
      await expect(inspector(page)).not.toContainText(draft);
      await page.reload();
      await expect(row(page, "row-000")).toBeVisible();
      await expect(row(page, edited)).toHaveCount(0);
      return;
    }
    await expect(editor).toHaveValue(text);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor).toHaveCount(0);
    await expect(inspector(page)).toContainText(draft);
    const saved = await request.get(path + edited, { headers: admin });
    expect(await saved.json()).toMatchObject({ _key: edited, title: draft });
    await page.reload();
    await row(page, edited).click();
    await expect(inspector(page)).toContainText(draft);
    if (count === 27) {
      await goToPage(page, 2);
      await expect(row(page, "row-026")).toBeVisible();
      const neighbor = await request.get(`${path}row-026`, { headers: admin });
      expect(await neighbor.json()).toMatchObject({ _key: "row-026", title: "Row 26" });
    }
  });
}

async function goToPage(page: Page, target: number) {
  for (let current = 1; current < target; current++) {
    await page.getByRole("button", { name: "Next page", exact: true }).click();
    await expect(page.locator(".current-page")).toHaveText(String(current + 1));
  }
}

/** Deletes the key through the inspector and the confirmation dialog. */
async function deleteThroughDialog(page: Page, key: string) {
  await page.locator(".key-button", { hasText: new RegExp(`^${key}$`) }).click();
  await expect(page.locator(".inspector")).toContainText(`"_key": "${key}"`);
  await page.getByRole("button", { name: "Delete", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const deleted = page.waitForResponse(
    (response) => response.request().method() === "DELETE" && response.url().endsWith(`/${key}`),
  );
  await dialog.getByRole("button", { name: "Delete document", exact: true }).click();
  expect((await deleted).status()).toBe(200);
  await expect(dialog).toHaveCount(0);
}

/** Pages backwards to page 1, then forwards through every page, collecting keys. */
async function browseAll(page: Page) {
  while (await page.getByRole("button", { name: "Previous page", exact: true }).isEnabled()) {
    const before = await page.locator(".current-page").textContent();
    await page.getByRole("button", { name: "Previous page", exact: true }).click();
    await expect(page.locator(".current-page")).not.toHaveText(before ?? "");
  }
  const keys: string[] = [];
  for (;;) {
    // A page being read shows "0 of N documents"; wait for its rows.
    await expect(page.locator(".pagination-summary")).toHaveText(/^\d+–\d+ of \d+ documents$/);
    keys.push(...(await keysOnPage(page)));
    const next = page.getByRole("button", { name: "Next page", exact: true });
    if (!(await next.isEnabled())) return keys;
    const before = await page.locator(".current-page").textContent();
    await next.click();
    await expect(page.locator(".current-page")).not.toHaveText(before ?? "");
  }
}

const cases = [
  { rows: 25, page: 1, summary: "1–24 of 24 documents", lastPage: 1 },
  { rows: 26, page: 1, summary: "1–25 of 25 documents", lastPage: 1 },
  { rows: 51, page: 1, summary: "1–25 of 50 documents", lastPage: 2 },
  { rows: 51, page: 2, summary: "26–50 of 50 documents", lastPage: 2 },
  // The last page held one row: deleting it steps back to the page before.
  { rows: 51, page: 3, summary: "26–50 of 50 documents", lastPage: 2 },
];

for (const { rows, page: at, summary, lastPage } of cases) {
  test(`deleting on page ${at} of ${rows} rows shows the shifted rows and every remaining key`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    await seed(request, admin, collection, rows);
    const before = await serverKeys(request, admin, collection);
    await page.goto(`/collections/${collection}`);
    await login(page);
    await expect(page.locator(".pagination-summary")).toHaveText(
      `1–${Math.min(25, rows)} of ${rows} documents`,
    );
    await goToPage(page, at);
    const victim = before[(at - 1) * 25] as string;
    await deleteThroughDialog(page, victim);

    const after = await serverKeys(request, admin, collection);
    expect(after).toEqual(before.filter((key) => key !== victim));
    await expect(page.locator(".pagination-summary")).toHaveText(summary);
    await expect(page.locator(".current-page")).toHaveText(String(Math.min(at, lastPage)));
    const shown = Math.min(at, lastPage);
    expect(await keysOnPage(page)).toEqual(after.slice((shown - 1) * 25, shown * 25));
    await expect(page.getByRole("button", { name: "Next page", exact: true })).toBeEnabled({
      enabled: shown < lastPage,
    });
    expect(await browseAll(page)).toEqual(after);
  });
}

test("a deletion that removed nothing leaves the count at the server's", async ({
  page,
  request,
  admin,
  collection,
}) => {
  await seed(request, admin, collection, 3);
  await page.goto(`/collections/${collection}`);
  await login(page);
  await expect(page.locator(".pagination-summary")).toHaveText("1–3 of 3 documents");
  // Another client deletes row-000 and adds two rows while this page is shown.
  await request.delete(`/api/documents/${collection}/row-000`, { headers: admin });
  for (const _key of ["row-100", "row-101"]) {
    await request.post("/api/documents", { headers: admin, data: { collection, _key } });
  }
  await deleteThroughDialog(page, "row-000");
  const after = await serverKeys(request, admin, collection);
  expect(after).toHaveLength(4);
  await expect(page.locator(".pagination-summary")).toHaveText("1–4 of 4 documents");
  expect(await keysOnPage(page)).toEqual(after);
});

for (const scenario of [
  "refresh",
  "retry",
  "new selection",
  "late selection",
  "removed",
  "two pages",
] as const) {
  test(`a forward page shift respects the inspected document after ${scenario}`, async ({
    page,
    request,
    collection,
    admin,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/`;
    const edited = "row-024";
    const draft = "Moved to another page";
    await seed(request, admin, collection, 25);
    await page.goto(`/collections/${collection}`);
    await login(page);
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
    const retry = scenario !== "refresh";
    if (retry) {
      diagnostics.allow("GET", "/api/documents", 503);
      await page.route(
        (url) => url.pathname === "/api/documents",
        (route) => route.fulfill({ status: 503, json: { error: "page unavailable" } }),
        { times: 1 },
      );
      await deletion.answer();
      await expect(page.getByRole("button", { name: "Retry collection" })).toBeVisible();
      await expect(editor).toHaveValue(text);
    }
    const additions = scenario === "two pages" ? 27 : scenario === "late selection" ? 3 : 2;
    for (let i = 0; i < additions; i++) {
      const key = i === 0 ? "aa" : i === 1 ? "ab" : `extra-${i}`;
      const response = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: key, title: key },
      });
      expect(response.status()).toBe(200);
    }
    if (scenario === "removed") {
      diagnostics.allow("GET", path + edited, 404);
      expect((await request.delete(path + edited, { headers: admin })).ok()).toBe(true);
    }
    const held =
      scenario === "new selection" || scenario === "late selection"
        ? await holdNext(page, "GET", "/api/documents")
        : null;
    if (retry) await page.getByRole("button", { name: "Retry collection" }).click();
    else await deletion.answer();
    if (held) {
      await held.arrived;
      if (scenario === "late selection") {
        await held.commit();
        const next = await holdNext(page, "GET", "/api/documents");
        await held.answer();
        await next.arrived;
        await row(page, "row-023").click();
        await next.answer();
        await expect(page.locator(".current-page")).toHaveText("2");
        await expect(inspector(page)).toContainText("row-023");
        await expect(row(page, "row-023")).toBeVisible();
        await expect(editor).toHaveCount(0);
        return;
      }
      await row(page, "row-011").click();
      await held.answer();
      await expect(row(page, "aa")).toBeVisible();
      await expect(inspector(page)).toContainText("row-011");
      await expect(editor).toHaveCount(0);
      return;
    }
    if (scenario === "removed") {
      await expect(row(page, "aa")).toBeVisible();
      await expect(editor).toHaveCount(0);
      await expect(inspector(page)).not.toContainText(edited);
      return;
    }
    await expect(page.locator(".pagination-summary")).toHaveText(
      additions === 2 ? "26–26 of 26 documents" : "1–25 of 51 documents",
    );
    await expect(editor).toHaveValue(text);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(editor).toHaveCount(0);
    await expect(inspector(page)).toContainText(draft);
    for (const key of [edited, "aa", "ab"]) {
      const response = await request.get(path + key, { headers: admin });
      expect(await response.json()).toMatchObject({
        _key: key,
        title: key === edited ? draft : key,
      });
    }
    await page.reload();
    await expect(row(page, "aa")).toBeVisible();
    await goToPage(page, additions === 2 ? 2 : 3);
    await row(page, edited).click();
    await expect(inspector(page)).toContainText(draft);
  });
}
