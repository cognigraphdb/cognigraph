import type { Graph as G6GraphType, IElementEvent, NodeData } from "@antv/g6";
import { EdgeEvent, Graph as G6Graph, NodeEvent } from "@antv/g6/dist/g6.min.js";
import { CornersOut, LockSimple, LockSimpleOpen, Minus, Plus } from "@phosphor-icons/react";
import { type ReactNode, type RefObject, useEffect, useRef, useState } from "react";
import documentIcon from "../assets/document.svg";
import selectedDocumentIcon from "../assets/document-selected.svg";
import { edgeCurves } from "../lib/graph-curves.ts";
import type {
  ExplorerGraph,
  ExplorerNode,
  ExplorerPath,
  ExplorerRelationship,
} from "../lib/graph-explorer.ts";
import type { Point, Positions } from "../lib/graph-layout.ts";

interface GraphCanvasProps {
  graph: ExplorerGraph;
  /** Where each node is drawn; computed by the screen, never by G6. */
  positions: Positions;
  rootId: string;
  selectedNodeId?: string;
  selectedEdgeId?: string;
  selectedPath?: ExplorerPath;
  onNode: (id: string) => void;
  onEdge: (id: string) => void;
}

interface G6NodeMeta {
  vertex: ExplorerNode["vertex"];
  depth: number;
  confidence?: number;
  root: boolean;
  selected: boolean;
  path: boolean;
}

interface G6EdgeMeta {
  relationship: ExplorerRelationship;
  selected: boolean;
  path: boolean;
}

const MINIMAP_RENDER_DELAY_MS = 0;
const GRAPH_DESTROY_GRACE_MS = 32;

export function GraphCanvas({
  graph,
  positions,
  rootId,
  selectedNodeId,
  selectedEdgeId,
  selectedPath,
  onNode,
  onEdge,
}: GraphCanvasProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const instanceRef = useRef<G6GraphType | null>(null);
  const initialGraphRef = useRef(graph);
  const positionsRef = useRef(positions);
  /** The position last given for each node drawn. */
  const givenRef = useRef<Positions>(new Map());
  const renderedRef = useRef(false);
  const onNodeRef = useRef(onNode);
  const onEdgeRef = useRef(onEdge);
  const selectionRef = useRef({ selectedNodeId, selectedEdgeId, selectedPath });
  const lockedRef = useRef(false);
  const [locked, setLocked] = useState(false);
  onNodeRef.current = onNode;
  onEdgeRef.current = onEdge;
  selectionRef.current = { selectedNodeId, selectedEdgeId, selectedPath };
  initialGraphRef.current = graph;
  positionsRef.current = positions;

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    let active = true;
    let instance: G6GraphType | null = null;
    let observer: ResizeObserver | null = null;
    let renderPromise: Promise<void> | null = null;
    const mountTimer = window.setTimeout(() => {
      if (!active) return;
      const selection = selectionRef.current;
      givenRef.current = new Map(positionsRef.current);
      instance = createGraph(
        container,
        initialGraphRef.current,
        positionsRef.current,
        rootId,
        selection.selectedNodeId,
        selection.selectedEdgeId,
        selection.selectedPath,
        lockedRef,
      );
      instanceRef.current = instance;
      instance.on(NodeEvent.CLICK, (event) =>
        onNodeRef.current((event as IElementEvent).target.id),
      );
      instance.on(EdgeEvent.CLICK, (event) =>
        onEdgeRef.current((event as IElementEvent).target.id),
      );
      observer = new ResizeObserver(() => instance?.resize());
      observer.observe(container);
      renderPromise = instance
        .render()
        .then(() => {
          if (active) renderedRef.current = true;
        })
        .catch((error: unknown) => {
          if (active) console.error("G6 graph rendering failed", error);
        });
    }, 0);
    return () => {
      active = false;
      renderedRef.current = false;
      window.clearTimeout(mountTimer);
      observer?.disconnect();
      instanceRef.current = null;
      if (instance && renderPromise) {
        const mountedInstance = instance;
        // G6's minimap queues a debounced AFTER_RENDER callback. Destroying the
        // graph in the render promise microtask clears its model before that
        // callback runs, so defer teardown by one short browser frame.
        void renderPromise.then(() => {
          window.setTimeout(() => mountedInstance.destroy(), GRAPH_DESTROY_GRACE_MS);
        });
      }
    };
  }, [rootId]);

  // Data changes are applied element by element and drawn without a layout:
  // nodes and edges that left the graph are removed, new ones are added at
  // their given positions, and a node already drawn moves only when the
  // screen gives it a different position (so a node the user dragged stays
  // where they put it). G6's updateData throws on unknown ids, so new
  // elements must be added, not updated.
  useEffect(() => {
    const instance = instanceRef.current;
    if (!instance || !renderedRef.current) return;
    const selection = selectionRef.current;
    const next = mapGraphData(
      graph,
      rootId,
      selection.selectedNodeId,
      selection.selectedEdgeId,
      selection.selectedPath,
      positions,
    );
    const given = givenRef.current;
    try {
      const nodeIds = new Set(next.nodes.map((node) => node.id));
      const edgeIds = new Set(next.edges.map((edge) => edge.id));
      const drawnNodes = new Set(instance.getNodeData().map((node) => node.id));
      const drawnEdges = new Set(instance.getEdgeData().map((edge) => String(edge.id)));
      const goneEdges = [...drawnEdges].filter((id) => !edgeIds.has(id));
      const goneNodes = [...drawnNodes].filter((id) => !nodeIds.has(id));
      if (goneEdges.length > 0) instance.removeEdgeData(goneEdges);
      if (goneNodes.length > 0) instance.removeNodeData(goneNodes);
      const added = next.nodes.filter((node) => !drawnNodes.has(node.id));
      const kept = next.nodes
        .filter((node) => drawnNodes.has(node.id))
        .map((node) =>
          samePoint(given.get(node.id), positions.get(node.id)) ? unplaced(node) : node,
        );
      if (added.length > 0) instance.addNodeData(added);
      if (kept.length > 0) instance.updateNodeData(kept);
      const newEdges = next.edges.filter((edge) => !drawnEdges.has(edge.id));
      if (newEdges.length > 0) instance.addEdgeData(newEdges);
      // A new node or a second edge can be in the way of one drawn before.
      const keptEdges = next.edges.filter((edge) => drawnEdges.has(edge.id));
      if (keptEdges.length > 0) instance.updateEdgeData(keptEdges);
    } catch (error) {
      console.error("G6 graph data update failed", error);
      return;
    }
    givenRef.current = new Map(positions);
    void instance.draw().catch((error: unknown) => {
      console.error("G6 graph redraw failed", error);
    });
  }, [graph, positions, rootId]);

  // Selection changes only restyle elements already in the model.
  useEffect(() => {
    const instance = instanceRef.current;
    if (!instance || !renderedRef.current) return;
    try {
      instance.updateData(
        mapGraphData(initialGraphRef.current, rootId, selectedNodeId, selectedEdgeId, selectedPath),
      );
    } catch (error) {
      console.error("G6 selection update failed", error);
      return;
    }
    void instance.draw().catch((error: unknown) => {
      console.error("G6 graph update failed", error);
    });
  }, [rootId, selectedEdgeId, selectedNodeId, selectedPath]);

  const toggleLock = () => {
    lockedRef.current = !lockedRef.current;
    setLocked(lockedRef.current);
  };

  return (
    <div className="g6-graph-shell">
      <div
        aria-label="Interactive graph visualization"
        className="g6-graph"
        ref={containerRef}
        role="application"
      />
      <div aria-label="Graph controls" className="g6-graph-controls" role="toolbar">
        <Control label="Zoom in" onClick={() => void instanceRef.current?.zoomBy(1.2)}>
          <Plus aria-hidden="true" size={17} />
        </Control>
        <Control label="Zoom out" onClick={() => void instanceRef.current?.zoomBy(0.8)}>
          <Minus aria-hidden="true" size={17} />
        </Control>
        <Control label="Fit graph to view" onClick={() => void instanceRef.current?.fitView()}>
          <CornersOut aria-hidden="true" size={16} />
        </Control>
        <Control
          label={locked ? "Unlock node positions" : "Lock node positions"}
          onClick={toggleLock}
        >
          {locked ? (
            <LockSimple aria-hidden="true" size={15} />
          ) : (
            <LockSimpleOpen aria-hidden="true" size={15} />
          )}
        </Control>
      </div>
    </div>
  );
}

function createGraph(
  container: HTMLElement,
  graph: ExplorerGraph,
  positions: Positions,
  rootId: string,
  selectedNodeId: string | undefined,
  selectedEdgeId: string | undefined,
  selectedPath: ExplorerPath | undefined,
  lockedRef: RefObject<boolean>,
) {
  return new G6Graph({
    container,
    autoFit: "view",
    // No layout: nodes are drawn where the screen placed them, so a large
    // graph never runs an iterative layout on the main thread.
    data: mapGraphData(graph, rootId, selectedNodeId, selectedEdgeId, selectedPath, positions),
    node: {
      type: "circle",
      style: nodeStyle,
    },
    edge: {
      type: "quadratic",
      style: edgeStyle,
    },
    behaviors: [
      "drag-canvas",
      "zoom-canvas",
      { type: "drag-element", key: "drag-node", enable: () => !lockedRef.current },
    ],
    plugins: [
      {
        type: "minimap",
        key: "minimap",
        position: "left-bottom",
        size: [120, 86],
        padding: 8,
        delay: MINIMAP_RENDER_DELAY_MS,
        containerStyle: {
          marginLeft: "12px",
          marginBottom: "12px",
          border: "1px solid #cfd8d6",
          borderRadius: "4px",
          background: "#fff",
        },
      },
    ],
  });
}

/** G6 data for the graph. With `positions`, each node carries its position
 * and each edge its curve; without, only their data, so an update restyles
 * them where they stand. */
function mapGraphData(
  graph: ExplorerGraph,
  rootId: string,
  selectedNodeId?: string,
  selectedEdgeId?: string,
  selectedPath?: ExplorerPath,
  positions?: Positions,
) {
  const curves = positions && edgeCurves(graph.edges, positions);
  return {
    nodes: graph.nodes.map((node) => {
      const point = positions?.get(node.id);
      return {
        id: node.id,
        ...(point ? { style: { x: point.x, y: point.y } } : {}),
        data: {
          vertex: node.vertex,
          depth: node.depth,
          confidence: node.confidence,
          root: node.id === rootId,
          selected: node.id === selectedNodeId,
          path: selectedPath?.vertexIds.includes(node.id) ?? false,
        } satisfies G6NodeMeta,
      };
    }),
    edges: graph.edges.map((relationship) => {
      return {
        id: relationship.id,
        source: relationship.from,
        target: relationship.to,
        // The control point of the curve lies twice as far out as its middle,
        // and G6 counts to the left.
        ...(curves ? { style: { curveOffset: -2 * (curves.get(relationship.id) ?? 0) } } : {}),
        data: {
          relationship,
          selected: relationship.id === selectedEdgeId,
          path: selectedPath?.edgeIds.includes(relationship.id) ?? false,
        } satisfies G6EdgeMeta,
      };
    }),
  };
}

function nodeStyle(datum: NodeData) {
  const meta = datum.data as unknown as G6NodeMeta;
  const key = String(meta.vertex._key ?? datum.id.split("/").at(-1));
  const title = String(meta.vertex.title ?? meta.vertex.name ?? "Document");
  const confidence = meta.confidence === undefined ? "" : `\n${meta.confidence.toFixed(2)}`;
  const highlighted = meta.root || meta.selected;
  return {
    size: meta.root ? 50 : 32,
    fill: highlighted ? "#087f7c" : "#fff",
    stroke: highlighted ? "#065f5d" : meta.path ? "#087f7c" : "#83918f",
    lineWidth: highlighted ? 2.5 : meta.path ? 2 : 1.2,
    cursor: "pointer" as const,
    icon: true,
    iconSrc: highlighted ? selectedDocumentIcon : documentIcon,
    iconWidth: meta.root ? 22 : 15,
    iconHeight: meta.root ? 22 : 15,
    labelText: `${key}\n${truncate(title, 23)}${confidence}`,
    // Labels hang below every node: right-extending labels on the left
    // half of a ring run inward across their own parent chain.
    labelPlacement: "bottom" as const,
    labelOffsetY: meta.root ? 7 : 4,
    labelFill: "#53605e",
    labelFontSize: 10,
    labelFontFamily: "Inter, ui-sans-serif, system-ui, sans-serif",
    labelFontWeight: meta.root ? 600 : 500,
    labelLineHeight: 13,
    labelTextAlign: "center" as const,
    labelTextBaseline: "top" as const,
  };
}

function edgeStyle(datum: { data?: Record<string, unknown> }) {
  const meta = datum.data as unknown as G6EdgeMeta;
  const edge = meta.relationship;
  const highlighted = meta.selected || meta.path;
  return {
    stroke: highlighted ? "#087f7c" : "#7d8987",
    lineWidth: meta.selected ? 3 : highlighted ? 2.2 : 1.2,
    endArrow: true,
    endArrowSize: 7,
    // Horizontal labels: rotated ones run along steep edges and straight
    // through the neighboring node labels.
    labelAutoRotate: false,
    labelText: `${edge.relationType}  ${edge.confidence.toFixed(2)}`,
    labelFill: highlighted ? "#087f7c" : "#687572",
    labelFontSize: 10,
    labelFontWeight: 500,
    labelBackground: true,
    labelBackgroundFill: "#fff",
    labelBackgroundFillOpacity: 0.9,
    labelPadding: [2, 4] as [number, number],
  };
}

function samePoint(left?: Point, right?: Point) {
  return left !== undefined && right !== undefined && left.x === right.x && left.y === right.y;
}

/** A node datum without its position. */
function unplaced<T extends { style?: unknown }>(node: T): Omit<T, "style"> {
  const { style: _style, ...rest } = node;
  return rest;
}

function truncate(value: string, length: number) {
  return value.length > length ? `${value.slice(0, length - 1)}…` : value;
}

function Control({
  label,
  onClick,
  children,
}: {
  label: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button aria-label={label} onClick={onClick} title={label} type="button">
      {children}
    </button>
  );
}
