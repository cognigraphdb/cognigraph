import { expect, test } from "./fixtures.ts";
import { expectRows, holdNext, inspector, passOnce, row, search } from "./held-requests.ts";
import { editor, goOffline, reconnect, setupReconnect, startDraft } from "./reconnect.ts";

setupReconnect();

for (const timing of ["during", "after", "renamed", "debounce"]) {
  test(`a previous lookup cannot replace a current confirmation (${timing})`, async ({
    page,
    request,
    collection,
    admin,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/beta`;
    diagnostics.allow("GET", path, 404);
    await search(page, "common");
    await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    await row(page, "beta").click();
    const draft = await startDraft(page);
    await goOffline(page);
    expect(
      (await request.patch(path, { headers: admin, data: { title: "Renamed" } })).status(),
    ).toBe(200);
    const previous = await holdNext(page, "GET", path);
    await reconnect(page);
    await previous.commit();
    await goOffline(page);
    if (timing !== "renamed") {
      expect((await request.delete(path, { headers: admin })).status()).toBe(200);
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key: "gamma", title: "Unrelated" },
          })
        ).status(),
      ).toBe(200);
    }
    const last = await holdNext(page, "POST", "/api/search/text");
    if (timing === "debounce") {
      await page.clock.pauseAt(new Date((await page.evaluate(() => Date.now())) + 1000));
      await reconnect(page);
      await previous.answer();
      await expect(page.locator("tbody")).toContainText("Renamed");
      await expect(page.getByRole("button", { name: "Retry search" })).toBeVisible();
      await page.clock.resume();
      await last.answer();
    } else await reconnect(page);
    await last.arrived;
    if (timing === "after") {
      await last.answer();
      await expectRows(page, ["alpha"]);
      await previous.answer();
    } else if (timing !== "debounce") {
      const read = page.waitForResponse((r) => new URL(r.url()).pathname === path);
      await previous.answer();
      await read;
      await expect(page.locator("tbody")).toContainText("Renamed");
      await last.answer();
    }
    if (timing === "renamed") {
      await expect(editor(page)).toHaveValue(draft);
      await expect(page.getByRole("button", { name: "Retry search" })).toHaveCount(0);
    } else {
      await expectRows(page, ["alpha"]);
      await expect(editor(page)).toHaveCount(0);
      expect((await request.get(path, { headers: admin })).status()).toBe(404);
    }
  });
}

for (const repeat of ["once", "failed", "failed after release", "deleted", "recreated"])
  test(`Generate checks a second lost hit after a repeat (${repeat})`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const prefix = `/api/documents/${collection}/`;
    await search(page, "common");
    await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    await row(page, "alpha").click();
    await startDraft(page);
    await goOffline(page);
    for (const key of ["alpha", "beta"])
      expect(
        (
          await request.patch(prefix + key, { headers: admin, data: { title: "Renamed" } })
        ).status(),
      ).toBe(200);
    const first = await holdNext(page, "GET", `${prefix}alpha`);
    await reconnect(page);
    await first.arrived;
    const path = `${prefix}beta`;
    if (repeat !== "once") {
      await goOffline(page);
      if (repeat === "deleted" || repeat === "recreated") {
        expect((await request.delete(path, { headers: admin })).status()).toBe(200);
        if (repeat === "recreated")
          expect(
            (
              await request.post("/api/documents", {
                headers: admin,
                data: { collection, _key: "beta", title: "Replacement" },
              })
            ).status(),
          ).toBe(200);
        else diagnostics.allow("GET", path, 404);
      }
      diagnostics.allow("POST", "/api/search/text", 503);
      await page.route(
        (url) => url.pathname === "/api/search/text",
        (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
        { times: 1 },
      );
      await reconnect(page);
      await expect(page.getByText(/Text search failed/)).toBeVisible();
      if (repeat === "failed after release") {
        const landed = page.waitForResponse((r) => r.url().endsWith(`${prefix}alpha`));
        await first.answer();
        await landed;
      }
    }
    await row(page, "beta").click();
    await startDraft(page);
    await page.getByRole("button", { name: "Cancel", exact: true }).click();
    let posts = 0;
    page.on("request", (r) => {
      if (new URL(r.url()).pathname === "/api/documents/embed") posts++;
    });
    const next = page.waitForRequest((r) =>
      [`${prefix}beta`, "/api/documents/embed"].includes(new URL(r.url()).pathname),
    );
    await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
    expect(new URL((await next).url()).pathname).toBe(`${prefix}beta`);

    if (repeat === "deleted") {
      await expect(row(page, "beta")).toHaveCount(0);
      expect(posts).toBe(0);
      expect((await request.get(path, { headers: admin })).status()).toBe(404);
      await first.answer();
      return;
    }
    const title = repeat === "recreated" ? "Replacement" : "Renamed";
    await expect(inspector(page)).toContainText(title);
    expect(posts).toBe(0);
    const stored = await request.get(`${prefix}beta`, { headers: admin });
    expect((await stored.json()).title).toBe(title);
    const second = page.waitForRequest((r) =>
      [`${prefix}beta`, "/api/documents/embed"].includes(new URL(r.url()).pathname),
    );
    await page.route(
      (url) => url.pathname === "/api/documents/embed",
      (route) => route.fulfill({ json: { model: "test" } }),
    );
    await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
    const posted = await second;
    expect(new URL(posted.url()).pathname).toBe("/api/documents/embed");
    expect(posted.postDataJSON().items[0].embedding_text).toContain(title);
    if (repeat !== "failed after release") await first.answer();
    await page.reload();
    await expect(page.locator("tbody")).toContainText(title);
  });

for (const timing of [
  "offline",
  "pending",
  "after",
  "moved",
  "moved after",
  "deleted",
  "unconfirmed",
  "unconfirmed after",
  "failed repeat",
]) {
  test(`a previous miss cannot close a recreated document (${timing})`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/beta`;
    diagnostics.allow("GET", path, 404);
    await search(page, "common");
    await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    await row(page, "beta").click();
    const draft = await startDraft(page);
    await goOffline(page);
    expect((await request.delete(path, { headers: admin })).status()).toBe(200);
    const previous = await holdNext(page, "GET", path);
    // More rows than the count make the console search again after 300 ms and
    // read for itself that the document is gone. That search gets no answer:
    // whether the console is offline by then is a question of speed.
    const endHold = await passOnce(page, "POST", "/api/search/text");
    await reconnect(page);
    await previous.commit();
    await goOffline(page);
    await endHold();
    const title =
      timing.startsWith("moved") || timing.startsWith("unconfirmed")
        ? "Replacement"
        : "Common replacement";
    if (timing !== "deleted") {
      expect(
        (
          await request.post("/api/documents", {
            headers: admin,
            data: { collection, _key: "beta", title },
          })
        ).status(),
      ).toBe(200);
    }
    const late = async () => {
      const reply = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 404);
      await previous.answer();
      await reply;
      await page.evaluate(
        () =>
          new Promise<void>((resolve) =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
          ),
      );
      await expect(editor(page)).toHaveValue(draft);
    };
    const refuse = async (route: import("@playwright/test").Route) =>
      route.fulfill({ status: 503, json: { error: "unavailable" } });
    if (timing === "offline") await late();
    if (timing.startsWith("unconfirmed")) {
      diagnostics.allow("GET", path, 503);
      await page.route((url) => url.pathname === path, refuse);
    }
    if (timing === "failed repeat") {
      diagnostics.allow("POST", "/api/search/text", 503);
    }
    const last = await holdNext(
      page,
      "POST",
      "/api/search/text",
      timing === "failed repeat" ? async (route) => () => refuse(route) : undefined,
    );
    await reconnect(page);
    await last.arrived;
    await expect(editor(page)).toHaveValue(draft);
    if (!timing.endsWith("after") && timing !== "offline" && timing !== "failed repeat")
      await late();
    await last.answer();
    if (timing === "deleted") {
      await expectRows(page, ["alpha"]);
      await expect(editor(page)).toHaveCount(0);
      expect((await request.get(path, { headers: admin })).status()).toBe(404);
      return;
    }
    if (timing.startsWith("unconfirmed") || timing === "failed repeat") {
      await expect(page.getByRole("button", { name: "Retry search" })).toBeVisible();
    } else await expect(page.locator("tbody")).toContainText(title);
    if (timing.endsWith("after") || timing === "failed repeat") await late();
    await expect(editor(page)).toHaveValue(draft);
    const stored = await request.get(path, { headers: admin });
    expect(stored.status()).toBe(200);
    const saved = await stored.json();
    expect(saved.title).toBe(title);
    expect(saved.note).toBeUndefined();
    await page.reload();
    await expect(page.locator("tbody")).toContainText(title);
  });
}

for (const timing of ["during", "after"]) {
  test(`a late positive read cannot authorize Generate across a failed search (${timing})`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const path = `/api/documents/${collection}/beta`;
    diagnostics.allow("POST", "/api/search/text", 503);
    await search(page, "common");
    await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    await row(page, "beta").click();
    const draft = await startDraft(page);
    const rename = async (title: string) =>
      expect((await request.patch(path, { headers: admin, data: { title } })).status()).toBe(200);
    await goOffline(page);
    // With no new hits to publish, the first repeat holds both rows.
    expect(
      (
        await request.patch(`/api/documents/${collection}/alpha`, {
          headers: admin,
          data: { title: "Moved" },
        })
      ).status(),
    ).toBe(200);
    await rename("Earlier");
    const old = await holdNext(page, "GET", path);
    await reconnect(page);
    await old.commit();
    await goOffline(page);
    await rename("Latest");
    const last = await holdNext(
      page,
      "POST",
      "/api/search/text",
      async (route) => () => route.fulfill({ status: 503, json: { error: "unavailable" } }),
    );
    await reconnect(page);
    await last.arrived;
    const land = async () => {
      const reply = page.waitForResponse((r) => r.url().endsWith(path));
      await old.answer();
      expect((await (await reply).json()).title).toBe("Earlier");
    };
    if (timing === "during") await land();
    await last.answer();
    await expect(page.getByText(/Text search failed/)).toBeVisible();
    if (timing === "after") await land();
    await expect(editor(page)).toHaveValue(draft);
    await page.getByRole("button", { name: "Cancel", exact: true }).click();
    const next = page.waitForRequest((r) =>
      [path, "/api/documents/embed"].includes(new URL(r.url()).pathname),
    );
    await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
    expect(new URL((await next).url()).pathname).toBe(path);
    await expect(inspector(page)).toContainText("Latest");
  });
}

test("an offline confirmation expires when reconnect starts", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const prefix = `/api/documents/${collection}/`,
    path = `${prefix}beta`;
  diagnostics.allow("GET", path, 404);
  await search(page, "common");
  await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
  await row(page, "alpha").click();
  await startDraft(page);
  await goOffline(page);
  expect(
    (await request.patch(`${prefix}alpha`, { headers: admin, data: { title: "Moved" } })).status(),
  ).toBe(200);
  expect((await request.delete(path, { headers: admin })).status()).toBe(200);
  const first = await holdNext(page, "GET", `${prefix}alpha`);
  await reconnect(page);
  await first.arrived;
  await goOffline(page);
  await row(page, "beta").click();
  const previous = await holdNext(page, "GET", path);
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await previous.commit();
  const draft = await startDraft(page);
  expect(
    (
      await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: "beta", title: "Common replacement" },
      })
    ).status(),
  ).toBe(200);
  const last = await holdNext(page, "POST", "/api/search/text");
  await reconnect(page);
  await last.arrived;
  const reply = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 404);
  await previous.answer();
  await reply;
  await last.answer();
  await first.answer();
  await expect(page.locator("tbody")).toContainText("Common replacement");
  await expect(editor(page)).toHaveValue(draft);
});
test("an embedding read-back cannot close a newer draft on reconnect", async ({
  page,
  request,
  admin,
  collection,
  diagnostics,
}) => {
  const path = `/api/documents/${collection}/beta`;
  diagnostics.allow("GET", path, 404);
  await search(page, "common");
  await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
  await row(page, "beta").click();
  await page.route("**/api/documents/embed", (route) =>
    route.fulfill({ json: { model: "synthetic" } }),
  );
  const held = await holdNext(page, "GET", path);
  await page.getByRole("button", { name: "Generate embedding", exact: true }).click();
  await held.arrived;
  expect((await request.delete(path, { headers: admin })).status()).toBe(200);
  await held.commit();
  const draft = await startDraft(page);
  await goOffline(page);
  expect(
    (
      await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: "beta", title: "Common replacement" },
      })
    ).status(),
  ).toBe(200);
  const last = await holdNext(page, "POST", "/api/search/text");
  await reconnect(page);
  await last.arrived;
  const reply = page.waitForResponse((r) => r.url().endsWith(path) && r.status() === 404);
  await held.answer();
  await reply;
  await last.answer();
  await expect(page.locator("tbody")).toContainText("Common replacement");
  await expect(editor(page)).toHaveValue(draft);
});
