import type { ExplorerGraph } from "./graph-explorer.ts";

export interface Point {
  x: number;
  y: number;
}

export type Positions = ReadonlyMap<string, Point>;

/** Distance between rings, and from an expanded node to its new nodes. */
const UNIT_RADIUS = 320;
/** Space each node takes along its ring or fan: room for its label. */
const NODE_SPACING = 250;
/** Distance between the staggered rings of one crowded depth. */
const BAND_GAP = 220;

/** Positions for the explorer's nodes, computed once per node in linear
 * time after a sort, on the main thread, with no iterative layout.
 *
 * Without `previous`, the root sits at the centre and each depth on its own
 * ring, wide enough for its nodes, or on a band of staggered rings when it
 * holds many; a depth lists its nodes in the order of their parents on the
 * depth inside it. With `previous` (an expansion), every node
 * already placed keeps its position, and the new nodes fan out from the
 * node they were reached through, on the side away from the root. */
export function placeNodes(
  graph: ExplorerGraph,
  rootId: string,
  previous?: Positions,
  anchorId?: string,
): Map<string, Point> {
  const parents = parentsOf(graph);
  const positions = new Map<string, Point>(previous ?? []);
  const unplaced = graph.nodes.filter((node) => !positions.has(node.id));
  if (unplaced.length === 0) return positions;

  if (positions.size === 0) {
    placeRings(unplaced, rootId, parents, positions);
    return positions;
  }

  const centre = positions.get(rootId) ?? { x: 0, y: 0 };
  const byDepth = [...unplaced].sort((left, right) => left.depth - right.depth);
  const children = new Map<string, string[]>();
  for (const node of byDepth) {
    let parent = parents.get(node.id);
    if (!parent || parent === node.id) parent = anchorId ?? rootId;
    const list = children.get(parent) ?? [];
    list.push(node.id);
    children.set(parent, list);
  }
  // Parents are placed before their children: walk outwards from what is
  // already placed, then place anything still left around the anchor.
  const queue = [...positions.keys()];
  const fan = (parent: string) => {
    const ids = children.get(parent);
    const origin = positions.get(parent);
    if (!ids || !origin) return;
    children.delete(parent);
    const fresh = ids.filter((id) => !positions.has(id));
    fanOut(fresh, origin, centre, positions);
    queue.push(...fresh);
  };
  while (queue.length > 0) fan(queue.shift() as string);
  const leftover = [...children.values()].flat().filter((id) => !positions.has(id));
  if (leftover.length > 0) {
    const origin = positions.get(anchorId ?? rootId) ?? centre;
    fanOut(leftover, origin, centre, positions);
  }
  return positions;
}

/** Each vertex's predecessor on the best-scored path that reaches it. */
function parentsOf(graph: ExplorerGraph): Map<string, string> {
  const parents = new Map<string, string>();
  for (const path of graph.paths) {
    path.vertexIds.forEach((id, index) => {
      const parent = path.vertexIds[index - 1];
      if (parent !== undefined && !parents.has(id)) parents.set(id, parent);
    });
  }
  return parents;
}

function placeRings(
  nodes: ExplorerGraph["nodes"],
  rootId: string,
  parents: Map<string, string>,
  positions: Map<string, Point>,
) {
  const rings = new Map<number, string[]>();
  nodes.forEach((node) => {
    const ring = node.id === rootId ? 0 : Math.max(1, node.depth);
    const list = rings.get(ring) ?? [];
    list.push(node.id);
    rings.set(ring, list);
  });
  const order = new Map(nodes.map((node, index) => [node.id, index]));
  const angles = new Map<string, number>();
  let radius = 0;
  for (const ring of [...rings.keys()].sort((left, right) => left - right)) {
    const ids = rings.get(ring) as string[];
    if (ring === 0) {
      positions.set(ids[0] as string, { x: 0, y: 0 });
      angles.set(ids[0] as string, 0);
      // Several start vertices: give the rest a ring of their own.
      if (ids.length === 1) continue;
    }
    const parentAngle = (id: string) => angles.get(parents.get(id) ?? "") ?? 0;
    ids.sort(
      (left, right) =>
        parentAngle(left) - parentAngle(right) || (order.get(left) ?? 0) - (order.get(right) ?? 0),
    );
    // A ring wide enough for its nodes, or, when that would be far wider
    // than the ring inside it, a band of staggered rings: node i goes to
    // ring i mod m, so the band keeps the angular order and every ring of
    // it keeps NODE_SPACING between neighbours.
    const inner = Math.max(ring * UNIT_RADIUS, radius + UNIT_RADIUS);
    const wide = (ids.length * NODE_SPACING) / (2 * Math.PI);
    const single = wide <= inner + 2 * UNIT_RADIUS;
    const bands = single ? 1 : Math.ceil(wide / inner);
    const base = single ? Math.max(inner, wide) : inner;
    ids.forEach((id, index) => {
      if (positions.has(id)) return;
      const angle = (2 * Math.PI * index) / ids.length;
      const at = base + (index % bands) * BAND_GAP;
      angles.set(id, angle);
      positions.set(id, { x: at * Math.cos(angle), y: at * Math.sin(angle) });
    });
    radius = base + (bands - 1) * BAND_GAP;
  }
}

/** Place `ids` on an arc of at most half a circle around `origin`, facing
 * away from `centre`, with `NODE_SPACING` between neighbours. */
function fanOut(ids: string[], origin: Point, centre: Point, positions: Map<string, Point>) {
  if (ids.length === 0) return;
  const outward =
    origin.x === centre.x && origin.y === centre.y
      ? 0
      : Math.atan2(origin.y - centre.y, origin.x - centre.x);
  const full = origin.x === centre.x && origin.y === centre.y;
  const span = full ? 2 * Math.PI : Math.PI;
  const radius = Math.max(UNIT_RADIUS, (ids.length * NODE_SPACING) / span);
  const arc = full ? 2 * Math.PI : Math.min(span, (ids.length * NODE_SPACING) / radius);
  ids.forEach((id, index) => {
    const angle = full
      ? (2 * Math.PI * index) / ids.length
      : outward - arc / 2 + (arc * (index + 0.5)) / ids.length;
    positions.set(id, {
      x: origin.x + radius * Math.cos(angle),
      y: origin.y + radius * Math.sin(angle),
    });
  });
}
