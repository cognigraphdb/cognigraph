import { readFile } from "node:fs/promises";
import { edition, expect, login, test } from "./fixtures.ts";

// Values a JavaScript number cannot hold (beyond 2^53) and a float with a
// zero fraction. Written as raw JSON text so nothing on the test side parses them.
const LITERALS = ['"big": 9007199254740993', '"negative": -9007199254740993', '"ratio": 1.0'];

test("console snapshot export saves the server's bytes unchanged", async ({
  page,
  request,
  admin,
  collection,
}) => {
  const body = `{"collection": "${collection}", "_key": "wide", ${LITERALS.join(", ")}}`;
  const created = await request.post("/api/documents", {
    headers: { ...admin, "Content-Type": "application/json" },
    data: body,
  });
  expect(created.status()).toBe(200);
  const stored = await (
    await request.get(`/api/documents/${collection}/wide`, { headers: admin })
  ).text();
  for (const literal of LITERALS)
    expect(stored.replaceAll(" ", "")).toContain(literal.replaceAll(" ", ""));

  await page.goto("/operations");
  await login(page);
  const exported = page.waitForResponse(
    (response) =>
      response.url().endsWith("/api/admin/export") && response.request().method() === "GET",
  );
  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Export", exact: true }).click();
  const served = await (await exported).body();
  const path = await (await download).path();
  const saved = await readFile(path);
  expect(saved.equals(served)).toBe(true);
  const text = saved.toString("utf8");
  for (const literal of LITERALS)
    expect(text.replaceAll(" ", "")).toContain(literal.replaceAll(" ", ""));
  await expect(page.locator(".result-body")).toContainText(`"bytes": ${served.length}`);

  // Import exists in Enterprise only. Remove the collection, restore it from
  // the saved file and read the exact values back.
  if (edition !== "enterprise") return;
  const removed = await request.delete(`/api/collections/${collection}`, { headers: admin });
  expect(removed.status()).toBe(200);
  expect(
    (await request.get(`/api/documents/${collection}/wide`, { headers: admin })).status(),
  ).toBe(404);
  const imported = await request.post("/api/admin/import", {
    headers: { ...admin, "Content-Type": "application/json" },
    data: text,
  });
  expect(imported.status(), await imported.text()).toBe(200);
  const restored = await (
    await request.get(`/api/documents/${collection}/wide`, { headers: admin })
  ).text();
  for (const literal of LITERALS)
    expect(restored.replaceAll(" ", "")).toContain(literal.replaceAll(" ", ""));
});
