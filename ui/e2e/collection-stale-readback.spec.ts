import { expect, test } from "./fixtures.ts";
import { holdNext, inspector, row, search } from "./held-requests.ts";
import { goOffline, reconnect, setupReconnect, startDraft } from "./reconnect.ts";

setupReconnect();

// A read-back that began under an earlier search can land when no search is
// pending. It shows what it read. It cannot stand in for the read Generate
// makes of a hit the later search lost.
for (const origin of ["page", "search"])
  test(`an earlier read-back from ${origin} leaves a lost hit to be read before Generate`, async ({
    page,
    request,
    admin,
    collection,
    diagnostics,
  }) => {
    const prefix = `/api/documents/${collection}/`;
    const generate = page.getByRole("button", { name: "Generate embedding", exact: true });
    const findBoth = async () => {
      await search(page, "common");
      await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
    };
    if (origin === "search") await findBoth();
    await page.route("**/api/documents/embed", (route) =>
      route.fulfill({ json: { model: "synthetic" } }),
    );
    // Generate on beta succeeds; the server answers its read-back with the
    // title stored now, and the console has not seen that answer yet.
    await row(page, "beta").click();
    const held = await holdNext(page, "GET", `${prefix}beta`);
    await generate.click();
    await held.arrived;
    await held.commit();
    if (origin === "page") await findBoth();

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
    // A failed repeat leaves both rows on screen and no search pending.
    await goOffline(page);
    diagnostics.allow("POST", "/api/search/text", 503);
    await page.route(
      (url) => url.pathname === "/api/search/text",
      (route) => route.fulfill({ status: 503, json: { error: "unavailable" } }),
      { times: 1 },
    );
    await reconnect(page);
    await expect(page.getByText(/Text search failed/)).toBeVisible();
    const landed = page.waitForResponse((r) => r.url().endsWith(`${prefix}beta`));
    await held.answer();
    await landed;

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
    await generate.click();
    expect(new URL((await next).url()).pathname).toBe(`${prefix}beta`);
    await expect(inspector(page)).toContainText("Renamed");
    expect(posts).toBe(0);

    // The document read for the review is the one Generate then sends.
    const second = page.waitForRequest((r) => new URL(r.url()).pathname === "/api/documents/embed");
    await generate.click();
    expect((await second).postDataJSON().items[0].embedding_text).toContain("Renamed");
    await first.answer();
  });

// When the later search still shows the document, the earlier read-back
// disagrees with what that search read. The console reads again by itself and
// never shows or sends the earlier version.
test("an earlier read-back of a hit the later search still shows is read again", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const path = `/api/documents/${collection}/beta`;
  const generate = page.getByRole("button", { name: "Generate embedding", exact: true });
  await search(page, "common");
  await expect(page.locator(".pagination-summary")).toContainText("of 2 retrieved");
  await page.route("**/api/documents/embed", (route) =>
    route.fulfill({ json: { model: "synthetic" } }),
  );
  await row(page, "beta").click();
  const held = await holdNext(page, "GET", path);
  await generate.click();
  await held.arrived;
  await held.commit();

  await goOffline(page);
  expect(
    (await request.patch(path, { headers: admin, data: { title: "Common renamed" } })).status(),
  ).toBe(200);
  await reconnect(page);
  await expect(page.locator("tbody")).toContainText("Common renamed");
  const reread = page.waitForRequest((r) => new URL(r.url()).pathname === path);
  await held.answer();
  await reread;
  await expect(inspector(page)).toContainText("Common renamed");
  await expect(page.locator("tbody")).not.toContainText("Common beta");

  const posted = page.waitForRequest((r) => new URL(r.url()).pathname === "/api/documents/embed");
  await generate.click();
  expect((await posted).postDataJSON().items[0].embedding_text).toContain("Common renamed");
});
