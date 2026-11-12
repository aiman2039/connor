import { useRef, type Dispatch, type ReactNode, type RefObject, type SetStateAction } from 'react';
import { ReactFlow, SelectionMode, type Edge, type Node, type ReactFlowInstance, type Viewport } from '@xyflow/react';
import type { FlowEdge, FlowNode } from '../api/types.js';
import { BriefNode } from '../chart/BriefNode.js';
import { applySelect, shortestPath } from '../chart/chartView.js';
import { canDrill } from '../chart/componentLevel.js';
import { FrameNode } from '../chart/FrameNode.js';
import { saveOverviewPin } from '../chart/overviewLayout.js';
import { RoutedEdge } from '../chart/RoutedEdge.js';
import { LaneNode } from '../layers/LaneNode.js';
import { keepBand } from '../schematic/schematic.js';
import type { MenuItem } from '../ui/ContextMenu.js';

const nodeTypes = { brief: BriefNode, frame: FrameNode, lane: LaneNode };
const edgeTypes = { routed: RoutedEdge };

type Point = { x: number; y: number };

export interface CanvasMenus {
  node: (node: FlowNode) => MenuItem[];
  selection: (ids: string[]) => MenuItem[];
  edge: (from: string, to: string) => MenuItem[];
  canvas: () => MenuItem[];
}

interface Props {
  paneRef: RefObject<HTMLDivElement | null>;
  /** The level's nodes (the menus and double-click look them up). */
  nodes: FlowNode[];
  rfNodes: Node[];
  rfEdges: Edge[];
  visibleEdges: FlowEdge[];
  onInit: (instance: ReactFlowInstance) => void;
  /** Route mode: the start node while waiting for a target click. */
  routeFrom: string | null;
  setRouteFrom: (id: string | null) => void;
  setRoutePath: (path: string[] | null) => void;
  notify: (text: string) => void;
  /** A plain click on a card: select it and show the Inspector. */
  selectNode: (id: string) => void;
  selectEdge: (from: string, to: string) => void;
  clearSelection: () => void;
  selectedIds: Set<string>;
  setSelectedIds: Dispatch<SetStateAction<Set<string>>>;
  openMenu: (menu: { x: number; y: number; title: string; items: MenuItem[] }) => void;
  menus: CanvasMenus;
  positions: Map<string, Point>;
  setPositions: Dispatch<SetStateAction<Map<string, Point>>>;
  layoutDir: 'DOWN' | 'RIGHT';
  /** The schematic keeps cards in their band when dragged. */
  schematic: boolean;
  /** Where dragged cards are pinned for this level and view. */
  pinLevel: string;
  /** Schematic with layers: a card dropped in another band proposes a `layer` change.
   *  `true` when it opened the proposal (the card then stays until it is decided). */
  onBandDrop?: (id: string, from: Point, to: Point) => boolean;
  setHoverId: (id: string | null) => void;
  /** The zoom after every pan or zoom (the header shows it). */
  onZoom: (zoom: number) => void;
  /** The viewport after each pan, zoom or fit ends (the footer counts cards off-screen). */
  onView: (view: Viewport) => void;
  openCard: (node: FlowNode) => void;
  openFileAt: (path: string, line: number) => void;
  /** Floats on the chart's bottom-left corner (the zoom controls); inside the chart, so the
   *  legend below it never hides under it. */
  corner?: ReactNode;
}

/** The React Flow chart and its pointer handlers. */
export function ChartCanvas(p: Props) {
  // Where the dragged card started: a drop that stays in its band keeps that band.
  const dragStart = useRef<Point | undefined>(undefined);
  // With `onBandDrop` a card may cross bands while dragged; else it keeps its band.
  const banded = p.schematic && !p.onBandDrop;
  return (
    <ReactFlow
      ref={p.paneRef}
      nodeDragThreshold={6}
      nodes={p.rfNodes}
      edges={p.rfEdges}
      nodeTypes={nodeTypes}
      edgeTypes={edgeTypes}
      fitView
      onlyRenderVisibleElements
      fitViewOptions={{ padding: 0.18, maxZoom: 1.15 }}
      minZoom={0.15}
      onInit={p.onInit}
      onNodeClick={(_, n) => {
        if (p.routeFrom && n.id !== p.routeFrom) {
          const path = shortestPath(
            p.visibleEdges.filter((e) => e.kind !== 'contains'),
            p.routeFrom,
            n.id,
          );
          p.setRoutePath(path);
          p.setRouteFrom(null);
          p.notify(path ? `Route: ${path.length - 1} hop(s)` : 'No route along the visible dependency edges between those nodes.');
          return;
        }
        p.selectNode(n.id);
      }}
      onNodeContextMenu={(e, n) => {
        e.preventDefault();
        const node = p.nodes.find((x) => x.id === n.id);
        if (!node) return;
        const multi = p.selectedIds.size > 1 && p.selectedIds.has(n.id);
        p.openMenu({
          x: e.clientX,
          y: e.clientY,
          title: multi ? `${p.selectedIds.size} selected` : node.title,
          items: multi ? p.menus.selection([...p.selectedIds]) : p.menus.node(node),
        });
      }}
      onSelectionContextMenu={(e, picked) => {
        e.preventDefault();
        p.openMenu({ x: e.clientX, y: e.clientY, title: `${picked.length} selected`, items: p.menus.selection(picked.map((n) => n.id)) });
      }}
      onEdgeContextMenu={(e, edge) => {
        e.preventDefault();
        const a = p.nodes.find((x) => x.id === edge.source)?.title ?? edge.source;
        const b = p.nodes.find((x) => x.id === edge.target)?.title ?? edge.target;
        p.openMenu({ x: e.clientX, y: e.clientY, title: `${a} → ${b}`, items: p.menus.edge(edge.source, edge.target) });
      }}
      onPaneContextMenu={(e) => {
        e.preventDefault();
        p.openMenu({ x: e.clientX, y: e.clientY, title: 'Canvas', items: p.menus.canvas() });
      }}
      onNodesChange={(changes) => {
        p.setSelectedIds((prev) => applySelect(prev, changes));
        // Nodes are controlled: apply drag moves so the node follows the pointer.
        const moves = changes.flatMap((c) => (c.type === 'position' && c.position ? [[c.id, c.position] as const] : []));
        if (moves.length > 0) {
          p.setPositions((prev) => {
            const next = new Map(prev);
            for (const [id, pos] of moves) next.set(id, keepBand(pos, prev.get(id), p.layoutDir, banded));
            return next;
          });
        }
      }}
      onEdgeClick={(_, e) => p.selectEdge(e.source, e.target)}
      onNodeMouseEnter={(_, n) => p.setHoverId(n.id)}
      onNodeMouseLeave={() => p.setHoverId(null)}
      onMove={(_, viewport) => p.onZoom(viewport.zoom)}
      onMoveEnd={(_, viewport) => p.onView(viewport)}
      className="labels-hover"
      defaultEdgeOptions={{ interactionWidth: 16 }}
      zoomOnDoubleClick={false}
      selectionMode={SelectionMode.Partial}
      // Drag on empty canvas pans (left or middle button); Shift+drag draws a
      // selection box; ⌘/Ctrl+click adds nodes. Dragging a node moves it.
      panOnDrag={[0, 1]}
      selectionKeyCode="Shift"
      panOnScroll
      multiSelectionKeyCode={['Meta', 'Control']}
      onNodeDoubleClick={(_, n) => {
        const found = p.nodes.find((x) => x.id === n.id);
        if (!found) return;
        if (canDrill(found)) p.openCard(found);
        else p.openFileAt(found.folder, found.line ?? 1);
      }}
      onNodeDragStart={(_, n) => {
        dragStart.current = p.positions.get(n.id);
      }}
      onNodeDragStop={(_, n) => {
        const from = dragStart.current ?? p.positions.get(n.id);
        dragStart.current = undefined;
        if (from && p.onBandDrop?.(n.id, from, n.position)) return;
        const held = keepBand(n.position, from, p.layoutDir, p.schematic);
        const pos = { x: Math.round(held.x), y: Math.round(held.y) };
        p.setPositions((prev) => {
          const next = new Map(prev);
          next.set(n.id, pos);
          return next;
        });
        saveOverviewPin(p.pinLevel, n.id, pos);
      }}
      onPaneClick={p.clearSelection}
    >
      {p.corner}
    </ReactFlow>
  );
}
