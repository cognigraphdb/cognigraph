import { expect, login, test } from "./fixtures.ts";

// The graph explorer shows at most this many nodes.
const NODE_BUDGET = 300;

test("a traversal past the node limit shows the limit and says what it left out", async ({
  page,
  request,
  admin,
  collection,
}) => {
  // A root, 20 children and 16 leaves under each: 341 nodes, 340 edges.
  const keys = ["root"];
  const edges: [string, string][] = [];
  for (let child = 0; child < 20; child++) {
    keys.push(`c${child}`);
    edges.push(["root", `c${child}`]);
    for (let leaf = 0; leaf < 16; leaf++) {
      keys.push(`c${child}-g${leaf}`);
      edges.push([`c${child}`, `c${child}-g${leaf}`]);
    }
  }
  const inBatches = async (jobs: (() => Promise<void>)[]) => {
    for (let start = 0; start < jobs.length; start += 25)
      await Promise.all(jobs.slice(start, start + 25).map((job) => job()));
  };
  await inBatches(
    keys.map((key) => async () => {
      const response = await request.post("/api/documents", {
        headers: admin,
        data: { collection, _key: key, title: key },
      });
      expect(response.status()).toBe(200);
    }),
  );
  await inBatches(
    edges.map(([from, to]) => async () => {
      const response = await request.post("/api/graph/relationships", {
        headers: admin,
        data: {
          from: `${collection}/${from}`,
          to: `${collection}/${to}`,
          relation_type: "contains",
        },
      });
      expect(response.status()).toBe(200);
    }),
  );

  await page.goto("/graph");
  await login(page);
  await page.getByPlaceholder("collection/key — e.g. labels/000ae256…").fill(`${collection}/root`);
  const traversal = page.waitForResponse((response) =>
    response.url().endsWith("/api/graph/traverse"),
  );
  await page.getByRole("button", { name: "Run traversal", exact: true }).click();
  expect((await traversal).status()).toBe(200);

  const note = page.locator(".graph-budget-note");
  await expect(note).toContainText(`Showing ${NODE_BUDGET} nodes, the explorer's limit`);
  await expect(note).toContainText("left out 41 nodes and 41 edges");
  await expect(
    page.getByRole("application", { name: "Interactive graph visualization" }),
  ).toBeVisible();

  // Expanding at the limit adds nothing and says so.
  const expansion = page.waitForResponse((response) =>
    response.url().endsWith("/api/graph/traverse"),
  );
  await page.getByRole("button", { name: "Expand from here", exact: true }).click();
  expect((await expansion).status()).toBe(200);
  await expect(page.getByText(/Node limit reached; 41 nodes left out/)).toBeVisible();
  await expect(note).toContainText(`Showing ${NODE_BUDGET} nodes`);
});
