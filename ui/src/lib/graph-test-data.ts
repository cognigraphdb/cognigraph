// Traversal responses for graph tests: trees whose paths look like the
// server's, one path per reachable vertex.

/** A traversal from `root` over a tree: `children` children, each with
 * `grandchildren` leaves. Leaf paths score lower than child paths, and
 * later children score lower than earlier ones. */
export function treeTraversal(root: string, children: number, grandchildren: number) {
  const vertex = (id: string) => ({ _id: id, _key: id.split("/").at(-1), title: id });
  const edge = (from: string, to: string) => ({
    _id: `edges/${from.split("/").at(-1)}-${to.split("/").at(-1)}`,
    _from: from,
    _to: to,
    relation_type: "contains",
    confidence: 0.9,
  });
  const results = [];
  for (let child = 0; child < children; child++) {
    const childId = `${root}-c${child}`;
    results.push({
      depth: 1,
      score: 1 - child / 1_000,
      vertices: [vertex(root), vertex(childId)],
      edges: [edge(root, childId)],
    });
    for (let leaf = 0; leaf < grandchildren; leaf++) {
      const leafId = `${childId}-g${leaf}`;
      results.push({
        depth: 2,
        score: 0.5 - child / 1_000 - leaf / 1_000_000,
        vertices: [vertex(root), vertex(childId), vertex(leafId)],
        edges: [edge(root, childId), edge(childId, leafId)],
      });
    }
  }
  return { count: results.length, results };
}
