import { describe, expect, test } from "bun:test";
import { admitTraversal } from "./graph-budget.ts";
import { parseTraversalResponse } from "./graph-explorer.ts";
import { placeNodes } from "./graph-layout.ts";
import { treeTraversal } from "./graph-test-data.ts";

const tree = (root: string, children: number, grandchildren: number) =>
  admitTraversal(
    undefined,
    parseTraversalResponse(treeTraversal(root, children, grandchildren)),
    root,
    10_000,
  ).graph;

const distance = (a: { x: number; y: number }, b: { x: number; y: number }) =>
  Math.hypot(a.x - b.x, a.y - b.y);

describe("placeNodes", () => {
  test("places every node, the root at the centre and each depth on its own ring", () => {
    const graph = tree("n/r", 15, 19);
    const positions = placeNodes(graph, "n/r");
    expect(positions.size).toBe(graph.nodes.length);
    expect(positions.get("n/r")).toEqual({ x: 0, y: 0 });
    const radius = (id: string) =>
      distance(positions.get(id) as { x: number; y: number }, { x: 0, y: 0 });
    const ring1 = graph.nodes.filter((node) => node.depth === 1).map((node) => radius(node.id));
    const ring2 = graph.nodes.filter((node) => node.depth === 2).map((node) => radius(node.id));
    expect(Math.max(...ring1) - Math.min(...ring1)).toBeLessThan(1e-6);
    expect(Math.min(...ring2)).toBeGreaterThan(Math.max(...ring1));
  });

  test("no two nodes are closer than the node spacing", () => {
    const graph = tree("n/r", 15, 19);
    const points = [...placeNodes(graph, "n/r").values()];
    let closest = Number.POSITIVE_INFINITY;
    for (let i = 0; i < points.length; i++)
      for (let j = i + 1; j < points.length; j++)
        closest = Math.min(closest, distance(points[i] as never, points[j] as never));
    expect(closest).toBeGreaterThanOrEqual(200);
  });

  test("a crowded depth is a band of rings, not one ring as wide as all its nodes", () => {
    const graph = tree("n/r", 15, 19);
    const radii = [...placeNodes(graph, "n/r").values()].map((point) =>
      distance(point, { x: 0, y: 0 }),
    );
    // One ring for 285 leaves would need a radius of about 11,300.
    expect(Math.max(...radii)).toBeLessThan(4_000);
  });

  test("a ring keeps siblings together, in the order of their parents", () => {
    const graph = tree("n/r", 3, 3);
    const positions = placeNodes(graph, "n/r");
    const angle = (id: string) => {
      const point = positions.get(id) as { x: number; y: number };
      return (Math.atan2(point.y, point.x) + 2 * Math.PI) % (2 * Math.PI);
    };
    const leaves = graph.nodes.filter((node) => node.depth === 2).map((node) => node.id);
    const byAngle = [...leaves].sort((a, b) => angle(a) - angle(b));
    expect(byAngle).toEqual(leaves);
  });

  test("an expansion leaves placed nodes where they were and places only the new ones", () => {
    const first = tree("n/r", 4, 0);
    // Positions a fresh layout would not produce, as after the user dragged.
    const before = new Map(
      [...placeNodes(first, "n/r")].map(([id, point]) => [
        id,
        { x: point.x + 37, y: point.y - 11 },
      ]),
    );
    const merged = admitTraversal(
      first,
      parseTraversalResponse(treeTraversal("n/r-c2", 5, 0)),
      "n/r-c2",
      100,
    ).graph;
    const after = placeNodes(merged, "n/r", before, "n/r-c2");
    for (const [id, point] of before) expect(after.get(id)).toEqual(point);
    expect(after.size).toBe(merged.nodes.length);
    const anchor = before.get("n/r-c2") as { x: number; y: number };
    for (let index = 0; index < 5; index++) {
      const point = after.get(`n/r-c2-c${index}`) as { x: number; y: number };
      // New nodes fan out from the anchor, away from the root.
      expect(distance(point, { x: 37, y: -11 })).toBeGreaterThan(
        distance(anchor, { x: 37, y: -11 }),
      );
    }
    const added = [...after].filter(([id]) => !before.has(id)).map(([, point]) => point);
    for (let i = 0; i < added.length; i++)
      for (let j = i + 1; j < added.length; j++)
        expect(distance(added[i] as never, added[j] as never)).toBeGreaterThanOrEqual(200);
  });

  test("an expansion places a node whose path starts outside the graph", () => {
    const graph = parseTraversalResponse({
      results: [
        { depth: 0, score: 1, vertices: [{ _id: "n/r" }], edges: [] },
        { depth: 1, score: 0.5, vertices: [{ _id: "n/gone" }, { _id: "n/a" }], edges: [] },
      ],
    });
    graph.nodes = graph.nodes.filter((node) => node.id !== "n/gone");
    const positions = placeNodes(graph, "n/r", new Map([["n/r", { x: 0, y: 0 }]]), "n/r");
    expect([...positions.keys()].sort()).toEqual(["n/a", "n/r"]);
  });

  test("siblings stay together even when path scores interleave them", () => {
    const vertex = (id: string) => ({ _id: id });
    const edge = (from: string, to: string) => ({ _id: `e/${from}-${to}`, _from: from, _to: to });
    const leaf = (parent: string, id: string, score: number) => ({
      depth: 2,
      score,
      vertices: [vertex("n/r"), vertex(parent), vertex(id)],
      edges: [edge("n/r", parent), edge(parent, id)],
    });
    const graph = admitTraversal(
      undefined,
      parseTraversalResponse({
        results: [
          {
            depth: 1,
            score: 0.9,
            vertices: [vertex("n/r"), vertex("n/a")],
            edges: [edge("n/r", "n/a")],
          },
          {
            depth: 1,
            score: 0.8,
            vertices: [vertex("n/r"), vertex("n/b")],
            edges: [edge("n/r", "n/b")],
          },
          leaf("n/a", "n/a1", 0.5),
          leaf("n/b", "n/b1", 0.45),
          leaf("n/a", "n/a2", 0.4),
          leaf("n/b", "n/b2", 0.35),
        ],
      }),
      "n/r",
      100,
    ).graph;
    const positions = placeNodes(graph, "n/r");
    const angle = (id: string) => {
      const point = positions.get(id) as { x: number; y: number };
      return (Math.atan2(point.y, point.x) + 2 * Math.PI) % (2 * Math.PI);
    };
    const leaves = ["n/a1", "n/b1", "n/a2", "n/b2"].sort((a, b) => angle(a) - angle(b));
    expect(leaves).toEqual(["n/a1", "n/a2", "n/b1", "n/b2"]);
  });

  test("the same graph is placed the same way every time", () => {
    const graph = tree("n/r", 6, 4);
    expect([...placeNodes(graph, "n/r")]).toEqual([...placeNodes(graph, "n/r")]);
  });

  test("a node no path reaches is still placed", () => {
    const graph = parseTraversalResponse({
      results: [{ depth: 1, score: 1, vertices: [{ _id: "n/a" }, { _id: "n/b" }], edges: [] }],
    });
    const positions = placeNodes(graph, "n/r");
    expect(positions.size).toBe(2);
  });
});
