import { describe, expect, test } from "bun:test";
import { edgeCurves } from "./graph-curves.ts";
import type { Positions } from "./graph-layout.ts";

const at = (points: Record<string, [number, number]>): Positions =>
  new Map(Object.entries(points).map(([id, [x, y]]) => [id, { x, y }]));
const edge = (from: string, to: string, id = `${from}-${to}`) => ({ id, from, to });

/** Where the curve of an edge is, a share of the way along it. */
function point(positions: Positions, from: string, to: string, curve: number, t: number) {
  const a = positions.get(from) as { x: number; y: number };
  const b = positions.get(to) as { x: number; y: number };
  const length = Math.hypot(b.x - a.x, b.y - a.y);
  const right = { x: -(b.y - a.y) / length, y: (b.x - a.x) / length };
  const off = 4 * t * (1 - t) * curve;
  return {
    x: a.x + (b.x - a.x) * t + right.x * off,
    y: a.y + (b.y - a.y) * t + right.y * off,
  };
}

function nearest(positions: Positions, from: string, to: string, curve: number, node: string) {
  const { x, y } = positions.get(node) as { x: number; y: number };
  let distance = Number.POSITIVE_INFINITY;
  for (let step = 0; step <= 1000; step++) {
    const on = point(positions, from, to, curve, step / 1000);
    distance = Math.min(distance, Math.hypot(on.x - x, on.y - y));
  }
  return distance;
}

describe("edgeCurves", () => {
  test("an edge with nothing in its way is straight", () => {
    const positions = at({ a: [0, 0], b: [320, 0], c: [160, 120], d: [640, 0] });
    expect(edgeCurves([edge("a", "b")], positions)).toEqual(new Map([["a-b", 0]]));
  });

  test("an edge goes round the nodes on its line, in any direction", () => {
    for (const [x, y] of [
      [1, 0],
      [0, 1],
      [-0.6, 0.8],
    ] as const) {
      const on = (r: number): [number, number] => [r * x, r * y];
      const positions = at({ root: on(0), a: on(320), b: on(640), c: on(-320), d: on(-640) });
      const curves = edgeCurves([edge("b", "d"), edge("a", "b")], positions);
      const curve = curves.get("b-d") as number;
      for (const node of ["root", "a", "c"]) {
        expect(nearest(positions, "b", "d", curve, node)).toBeGreaterThan(30);
      }
      expect(curves.get("a-b")).toBe(0);
    }
  });

  test("it goes above the nodes when both sides are free", () => {
    const positions = at({ a: [0, 0], m: [320, 0], b: [640, 0] });
    for (const [from, to] of [
      ["a", "b"],
      ["b", "a"],
    ] as const) {
      const curve = edgeCurves([edge(from, to)], positions).get(`${from}-${to}`) as number;
      expect(point(positions, from, to, curve, 0.5).y).toBeLessThan(-30);
    }
  });

  test("it takes the side that is free", () => {
    for (const side of [1, -1]) {
      // One node on the line, and more on one side of it.
      const positions = at({
        a: [0, 0],
        b: [800, 0],
        middle: [400, 0],
        first: [400, 60 * side],
        second: [400, 120 * side],
      });
      const curve = edgeCurves([edge("a", "b")], positions).get("a-b") as number;
      expect(Math.sign(curve)).toBe(-side);
      // The same way round for the edge that points back.
      const back = edgeCurves([edge("b", "a")], positions).get("b-a") as number;
      expect(Math.sign(back)).toBe(side);
    }
  });

  test("edges between the same nodes lie beside each other", () => {
    const positions = at({ a: [0, 0], b: [320, 0] });
    const joined = [edge("a", "b", "1"), edge("b", "a", "2"), edge("a", "b", "3")];
    const middles = (edges: typeof joined) => {
      const curves = edgeCurves(edges, positions);
      return edges
        .map(({ id, from, to }) => point(positions, from, to, curves.get(id) as number, 0.5).y)
        .map(Math.round)
        .sort((a, b) => a - b);
    };
    expect(middles(joined)).toEqual([-44, 0, 44]);
    // One each way, which is the same curve when the way is not regarded.
    expect(middles(joined.slice(0, 2))).toEqual([-22, 22]);
  });

  test("edges between the same nodes go round a third one together", () => {
    const positions = at({ a: [0, 0], m: [320, 0], b: [640, 0] });
    const curves = edgeCurves([edge("a", "b", "1"), edge("a", "b", "2")], positions);
    const [first, second] = [curves.get("1") as number, curves.get("2") as number];
    expect(Math.abs(first - second)).toBe(44);
    for (const curve of [first, second]) {
      expect(nearest(positions, "a", "b", curve, "m")).toBeGreaterThan(30);
    }
  });

  test("a wall of nodes, a loop and a node without a place are no failure", () => {
    const wall = Object.fromEntries(
      Array.from({ length: 60 }, (_, i) => [`w${i}`, [400, (i - 30) * 30] as [number, number]]),
    );
    const positions = at({ a: [0, 0], b: [800, 0], ...wall });
    const curves = edgeCurves([edge("a", "b"), edge("a", "a"), edge("a", "gone")], positions);
    for (const curve of curves.values()) expect(Number.isFinite(curve)).toBe(true);
    expect(curves.size).toBe(3);
  });
});
