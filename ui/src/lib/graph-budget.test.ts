import { describe, expect, test } from "bun:test";
import { admitTraversal, GRAPH_NODE_BUDGET } from "./graph-budget.ts";
import { parseTraversalResponse } from "./graph-explorer.ts";
import { treeTraversal } from "./graph-test-data.ts";

const ids = (graph: { nodes: { id: string }[] }) => graph.nodes.map((node) => node.id);

describe("admitTraversal", () => {
  test("a traversal within the budget is admitted whole", () => {
    const incoming = parseTraversalResponse(treeTraversal("n/r", 3, 2));
    const admitted = admitTraversal(undefined, incoming, "n/r", 10);
    expect(admitted.omittedNodes).toBe(0);
    expect(admitted.omittedEdges).toBe(0);
    expect(admitted.graph.nodes).toHaveLength(10);
    expect(admitted.graph.edges).toHaveLength(9);
    expect(admitted.graph.paths).toHaveLength(9);
  });

  test("above the budget the root and the shallowest, best-scored nodes are kept", () => {
    const incoming = parseTraversalResponse(treeTraversal("n/r", 3, 2));
    const admitted = admitTraversal(undefined, incoming, "n/r", 6);
    expect(ids(admitted.graph)).toEqual([
      "n/r",
      "n/r-c0",
      "n/r-c1",
      "n/r-c2",
      "n/r-c0-g0",
      "n/r-c0-g1",
    ]);
    expect(admitted.omittedNodes).toBe(4);
    expect(admitted.omittedEdges).toBe(4);
  });

  test("edges and paths are kept only when every vertex they touch is kept", () => {
    const incoming = parseTraversalResponse(treeTraversal("n/r", 3, 2));
    const admitted = admitTraversal(undefined, incoming, "n/r", 6);
    const kept = new Set(ids(admitted.graph));
    for (const edge of admitted.graph.edges) {
      expect(kept.has(edge.from) && kept.has(edge.to)).toBe(true);
    }
    for (const path of admitted.graph.paths) {
      expect(path.vertexIds.every((id) => kept.has(id))).toBe(true);
    }
    expect(admitted.graph.edges).toHaveLength(5);
    expect(admitted.graph.paths).toHaveLength(5);
  });

  test("an expansion keeps every node already shown and fills only the room left", () => {
    const first = admitTraversal(
      undefined,
      parseTraversalResponse(treeTraversal("n/r", 3, 0)),
      "n/r",
      6,
    );
    expect(first.graph.nodes).toHaveLength(4);
    const expansion = parseTraversalResponse(treeTraversal("n/r-c1", 4, 0));
    const admitted = admitTraversal(first.graph, expansion, "n/r-c1", 6);
    expect(ids(admitted.graph)).toEqual([
      "n/r",
      "n/r-c0",
      "n/r-c1",
      "n/r-c2",
      "n/r-c1-c0",
      "n/r-c1-c1",
    ]);
    expect(admitted.omittedNodes).toBe(2);
    expect(admitted.omittedEdges).toBe(2);
    expect(admitted.graph.nodes.find((node) => node.id === "n/r-c1-c0")?.depth).toBe(2);
  });

  test("an expansion of a graph at the budget adds edges between shown nodes only", () => {
    const first = admitTraversal(
      undefined,
      parseTraversalResponse(treeTraversal("n/r", 2, 0)),
      "n/r",
      3,
    );
    const back = parseTraversalResponse({
      results: [
        {
          depth: 1,
          score: 1,
          vertices: [{ _id: "n/r-c0" }, { _id: "n/r-c1" }],
          edges: [{ _id: "edges/x", _from: "n/r-c0", _to: "n/r-c1", confidence: 1 }],
        },
        {
          depth: 1,
          score: 0.9,
          vertices: [{ _id: "n/r-c0" }, { _id: "n/new" }],
          edges: [{ _id: "edges/y", _from: "n/r-c0", _to: "n/new", confidence: 1 }],
        },
      ],
    });
    const admitted = admitTraversal(first.graph, back, "n/r-c0", 3);
    expect(ids(admitted.graph)).toEqual(["n/r", "n/r-c0", "n/r-c1"]);
    expect(admitted.graph.edges.map((edge) => edge.id)).toContain("edges/x");
    expect(admitted.omittedNodes).toBe(1);
    expect(admitted.omittedEdges).toBe(1);
  });

  test("the start vertex is kept even when its paths score lowest", () => {
    const incoming = parseTraversalResponse({
      results: [
        { depth: 1, score: 0.1, vertices: [{ _id: "n/a" }, { _id: "n/b" }], edges: [] },
        { depth: 0, score: 0, vertices: [{ _id: "n/r" }], edges: [] },
      ],
    });
    expect(ids(admitTraversal(undefined, incoming, "n/r", 1).graph)).toEqual(["n/r"]);
  });

  test("depth comes before path score", () => {
    const incoming = parseTraversalResponse({
      results: [
        {
          depth: 2,
          score: 0.9,
          vertices: [{ _id: "n/r" }, { _id: "n/x" }, { _id: "n/y" }],
          edges: [
            { _id: "e/rx", _from: "n/r", _to: "n/x", confidence: 1 },
            { _id: "e/xy", _from: "n/x", _to: "n/y", confidence: 1 },
          ],
        },
        {
          depth: 1,
          score: 0.1,
          vertices: [{ _id: "n/r" }, { _id: "n/z" }],
          edges: [{ _id: "e/rz", _from: "n/r", _to: "n/z", confidence: 1 }],
        },
      ],
    });
    expect(ids(admitTraversal(undefined, incoming, "n/r", 3).graph)).toEqual(["n/r", "n/x", "n/z"]);
  });

  test("a budget below one still shows the start vertex", () => {
    const incoming = parseTraversalResponse(treeTraversal("n/r", 2, 0));
    const admitted = admitTraversal(undefined, incoming, "n/r", 0);
    expect(ids(admitted.graph)).toEqual(["n/r"]);
    expect(admitted.omittedNodes).toBe(2);
  });

  test("the budget is a few hundred nodes", () => {
    expect(GRAPH_NODE_BUDGET).toBeGreaterThanOrEqual(100);
    expect(GRAPH_NODE_BUDGET).toBeLessThanOrEqual(1_000);
  });
});
