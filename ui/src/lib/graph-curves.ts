import type { ExplorerRelationship } from "./graph-explorer.ts";
import type { Point, Positions } from "./graph-layout.ts";

/** Distance an edge keeps from the nodes it does not belong to. */
const CLEARANCE = 40;
/** Distance between the middles of two edges that join the same nodes. */
const LANE_GAP = 44;
/** Curves tried on each side of the straight line, `CLEARANCE` apart. */
const TRIES = 8;

type Edge = Pick<ExplorerRelationship, "id" | "from" | "to">;

/** A node as an edge sees it: how far along the edge, from 0 to 1, and how
 * far to its right. */
interface Beside {
  along: number;
  right: number;
}

/** How far the middle of each edge lies to the right of the straight line
 * between its nodes, seen from its start; 0 for a straight edge.
 *
 * Edges that join the same two nodes lie beside each other, and an edge that
 * would run behind a third node goes round it. When every curve meets a
 * node, the one that keeps the most distance is taken. */
export function edgeCurves(edges: readonly Edge[], positions: Positions): Map<string, number> {
  const pairs = new Map<string, Edge[]>();
  for (const edge of edges) {
    const pair = JSON.stringify([edge.from, edge.to].sort());
    const joined = pairs.get(pair);
    if (joined) joined.push(edge);
    else pairs.set(pair, [edge]);
  }
  const curves = new Map<string, number>();
  for (const pair of pairs.values()) {
    const { from, to } = pair[0] as Edge;
    const lanes = pair.map((_, index) => (index - (pair.length - 1) / 2) * LANE_GAP);
    // Labels hang below the nodes, so the way over them comes first.
    const goesRight = (positions.get(to)?.x ?? 0) > (positions.get(from)?.x ?? 0);
    const shift = freeShift(nodesBeside(from, to, positions), lanes, goesRight ? -1 : 1);
    pair.forEach((edge, index) => {
      const right = shift + (lanes[index] as number);
      // What is right of one edge is left of an edge that points back.
      curves.set(edge.id, edge.from === from ? right : -right);
    });
  }
  return curves;
}

function nodesBeside(from: string, to: string, positions: Positions): Beside[] {
  const start = positions.get(from);
  const end = positions.get(to);
  if (!start || !end) return [];
  const line: Point = { x: end.x - start.x, y: end.y - start.y };
  const length = Math.hypot(line.x, line.y);
  if (length === 0) return [];
  const beside: Beside[] = [];
  for (const [id, point] of positions) {
    if (id === from || id === to) continue;
    const x = point.x - start.x;
    const y = point.y - start.y;
    const along = (x * line.x + y * line.y) / length ** 2;
    // The y axis points down, so this is the right-hand side.
    if (along > 0 && along < 1) beside.push({ along, right: (y * line.x - x * line.y) / length });
  }
  return beside;
}

/** The smallest shift with which every lane keeps its distance; of two equal
 * ones, that on the side `first` (1 is right, -1 left). */
function freeShift(nodes: Beside[], lanes: number[], first: 1 | -1): number {
  let best = { shift: 0, distance: -1 };
  for (let step = 0; step <= TRIES; step++) {
    const out = step * CLEARANCE * first;
    for (const shift of step === 0 ? [0] : [out, -out]) {
      let distance = Number.POSITIVE_INFINITY;
      for (const { along, right } of nodes) {
        // A quadratic curve is this share of its middle's distance away.
        const share = 4 * along * (1 - along);
        for (const lane of lanes) {
          distance = Math.min(distance, Math.abs((shift + lane) * share - right));
        }
      }
      if (distance >= CLEARANCE) return shift;
      if (distance > best.distance) best = { shift, distance };
    }
  }
  return best.shift;
}
