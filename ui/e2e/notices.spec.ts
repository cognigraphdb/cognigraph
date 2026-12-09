import { expect, login, test } from "./fixtures.ts";

// How long a console notice stays on screen.
const NOTICE_MS = 2_600;

test("a notice raised while another is still open stays for its own time and then closes", async ({
  page,
  request,
  admin,
  collection,
}) => {
  for (const key of ["root", "child"]) {
    const response = await request.post("/api/documents", {
      headers: admin,
      data: { collection, _key: key, title: key },
    });
    expect(response.status()).toBe(200);
  }
  const edge = await request.post("/api/graph/relationships", {
    headers: admin,
    data: { from: `${collection}/root`, to: `${collection}/child`, relation_type: "contains" },
  });
  expect(edge.status()).toBe(200);

  // The second traversal's answer is held until the first notice has been on
  // screen for most of its time, so the second notice opens while the first
  // is about to close.
  let firstShownAt = 0;
  let traversals = 0;
  await page.route("**/api/graph/traverse", async (route) => {
    traversals += 1;
    if (traversals === 1) return route.continue();
    const response = await route.fetch();
    await new Promise((resolve) =>
      setTimeout(resolve, Math.max(0, firstShownAt + NOTICE_MS - 800 - Date.now())),
    );
    await route.fulfill({ response });
  });

  await page.goto("/graph");
  await login(page);
  await page.getByPlaceholder("collection/key — e.g. labels/000ae256…").fill(`${collection}/root`);
  await page.getByRole("button", { name: "Run traversal", exact: true }).click();
  await expect(page.getByText("Graph traversal completed")).toBeVisible();
  firstShownAt = Date.now();

  // Expanding the root again finds nothing new and says so.
  await page.getByRole("button", { name: "Expand from here", exact: true }).click();
  const second = page.getByText("No additional neighbors found from this node");
  await expect(second).toBeVisible();
  // Still there well after the first notice's time ran out ...
  await page.waitForTimeout(NOTICE_MS - 1_000);
  expect(await second.isVisible()).toBe(true);
  // ... and gone once its own time has passed.
  await expect(second).toBeHidden({ timeout: NOTICE_MS + 2_000 });
});
