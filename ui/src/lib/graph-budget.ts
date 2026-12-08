import { type ExplorerGraph, mergeExplorerGraphs } from "./graph-explorer.ts";

/** Nodes the graph explorer shows at most. A traversal or expansion that
 * would go past it keeps what is already shown, admits the nearest and
 * best-scored new nodes into the room left, and reports what it left out. */
export const GRAPH_NODE_BUDGET = 300;

export interface AdmittedGraph {
  graph: ExplorerGraph;
  /** New nodes of this traversal that were not admitted. */
  omittedNodes: number;
  /** New edges of this traversal that touch a node not admitted. */
  omittedEdges: number;
}

/** Add `incoming` (a traversal from `anchorId`) to `current` within the
 * node budget. Nodes already shown always stay. New nodes are admitted in
 * this order: the anchor, then by depth, then by the score of the best
 * path that reaches them, then by id. An edge or path is kept only when all
 * of its vertices are shown. */
export function admitTraversal(
  current: ExplorerGraph | undefined,
  incoming: ExplorerGraph,
  anchorId: string,
  budget = GRAPH_NODE_BUDGET,
): AdmittedGraph {
  const shown = new Set(current?.nodes.map((node) => node.id));
  const rank = new Map<string, number>();
  incoming.paths.forEach((path, index) => {
    for (const id of path.vertexIds) if (!rank.has(id)) rank.set(id, index);
  });
  const candidates = incoming.nodes
    .filter((node) => !shown.has(node.id))
    .sort(
      (left, right) =>
        Number(right.id === anchorId) - Number(left.id === anchorId) ||
        left.depth - right.depth ||
        (rank.get(left.id) ?? Number.MAX_SAFE_INTEGER) -
          (rank.get(right.id) ?? Number.MAX_SAFE_INTEGER) ||
        (left.id < right.id ? -1 : left.id > right.id ? 1 : 0),
    );
  const room = Math.max(0, Math.max(1, budget) - shown.size);
  const admitted = new Set(candidates.slice(0, room).map((node) => node.id));
  const kept = (id: string) => shown.has(id) || admitted.has(id);

  const edges = incoming.edges.filter((edge) => kept(edge.from) && kept(edge.to));
  // An edge already shown joins two shown nodes, so every edge dropped here
  // is new.
  const omittedEdges = incoming.edges.length - edges.length;
  const filtered: ExplorerGraph = {
    nodes: incoming.nodes.filter((node) => kept(node.id)),
    edges,
    paths: incoming.paths.filter((path) => path.vertexIds.every(kept)),
    raw: incoming.raw,
  };
  // Admission order, so the shown graph lists its nodes nearest first.
  if (!current) {
    const order = new Map(candidates.map((node, index) => [node.id, index]));
    filtered.nodes.sort((left, right) => (order.get(left.id) ?? 0) - (order.get(right.id) ?? 0));
  }
  return {
    graph: current ? mergeExplorerGraphs(current, filtered, anchorId) : filtered,
    omittedNodes: candidates.length - admitted.size,
    omittedEdges,
  };
}
