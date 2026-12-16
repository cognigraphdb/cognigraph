import type { Page } from "@playwright/test";
import { expect, login, test } from "./fixtures.ts";

// Editing one document again and again must not leave a copy per save in the
// page's memory: the console keeps the versions it shows, not their history.

/** Live documents in the page, after a collection, whose title starts with `prefix`. */
async function documentsInMemory(page: Page, prefix: string) {
  const cdp = await page.context().newCDPSession(page);
  try {
    await cdp.send("HeapProfiler.collectGarbage");
    const prototype = await cdp.send("Runtime.evaluate", { expression: "Object.prototype" });
    const { objects } = await cdp.send("Runtime.queryObjects", {
      prototypeObjectId: prototype.result.objectId as string,
    });
    const { result } = await cdp.send("Runtime.callFunctionOn", {
      objectId: objects.objectId as string,
      functionDeclaration: `function (prefix) {
        const own = (object, name) => Object.getOwnPropertyDescriptor(object, name)?.value;
        return this.filter((object) => {
          const title = own(object, "title");
          return own(object, "raw") && typeof title === "string" && title.startsWith(prefix);
        }).length;
      }`,
      arguments: [{ value: prefix }],
      returnByValue: true,
    });
    return result.value as number;
  } finally {
    await cdp.detach();
  }
}

async function saveTitle(page: Page, title: string) {
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = JSON.parse(await editor.inputValue());
  await editor.fill(JSON.stringify({ ...draft, title }));
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(editor).toHaveCount(0);
  await expect(page.locator(".inspector")).toContainText(title);
}

const SAVES = 12;

for (const search of ["", "kept"]) {
  test(`repeated saves ${search ? "of a search hit" : "while browsing"} keep no history in memory`, async ({
    page,
    request,
    admin,
    collection,
  }) => {
    const created = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key: "kept", title: "Version 0 kept" },
    });
    expect(created.status()).toBe(200);
    await page.goto(`/collections/${collection}`);
    await login(page);
    if (search) {
      await page.getByRole("textbox", { name: "Search documents" }).fill(search);
      await expect(page.locator(".pagination-summary")).toHaveText("1–1 of 1 retrieved");
    }
    await expect(page.locator(".inspector")).toContainText("Version 0 kept");
    for (let save = 1; save <= SAVES; save += 1) await saveTitle(page, `Version ${save} kept`);

    // React may hold the state of its last two renders beside the current one.
    expect(await documentsInMemory(page, "Version ")).toBeLessThanOrEqual(SAVES / 2);
    const stored = await request.get(`/api/documents/${collection}/kept`, { headers: admin });
    expect(await stored.json()).toMatchObject({ title: `Version ${SAVES} kept` });
  });
}
