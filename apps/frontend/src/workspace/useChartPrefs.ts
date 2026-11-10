import { useMemo, useState } from 'react';
import { api } from '../api/api.js';
import type { FlowNode, GraphMode } from '../api/types.js';
import type { NodeDetail } from '../chart/BriefNode.js';
import { edgeKey, pathEdgeKeys } from '../chart/chartView.js';
import type { EdgeShape } from '../chart/density.js';
import type { Spacing } from '../chart/layout.js';
import { readStored } from '../ui/safeStorage.js';
import type { ToastLevel } from '../ui/toasts.js';

/** Chart layout and edge-layer choices; detail, arrows and spacing are remembered per browser. */
export function useChartPrefs() {
  const [layoutDir, setLayoutDir] = useState<'DOWN' | 'RIGHT'>('DOWN');
  const [nodeDetail, setNodeDetail] = useState<NodeDetail>(() => {
    const v = readStored('connor.nodeDetail');
    return v === 'full' || v === 'names' ? v : 'auto';
  });
  /** Arrow shape: auto = curves on dense levels (right angles share segments there), right angles elsewhere. */
  const [edgeShape, setEdgeShape] = useState<EdgeShape>(() => {
    const v = readStored('connor.edgeShape');
    return v === 'right' || v === 'curved' ? v : 'auto';
  });
  const [spacing, setSpacing] = useState<Spacing>(() => {
    const v = readStored('connor.spacing');
    return v === 'compact' || v === 'wide' ? v : 'normal';
  });
  const [showHierarchyEdges, setShowHierarchyEdges] = useState(false);
  const [showDependencyEdges, setShowDependencyEdges] = useState(true);
  const [showDataFlowEdges, setShowDataFlowEdges] = useState(true);
  return {
    layoutDir,
    setLayoutDir,
    nodeDetail,
    setNodeDetail,
    edgeShape,
    setEdgeShape,
    spacing,
    setSpacing,
    showHierarchyEdges,
    setShowHierarchyEdges,
    showDependencyEdges,
    setShowDependencyEdges,
    showDataFlowEdges,
    setShowDataFlowEdges,
  };
}

interface RouteDeps {
  selectedId: string | null;
  graphMode: GraphMode;
  nodes: FlowNode[];
  notify: (text: string, level?: ToastLevel) => void;
  notifyError: (e: unknown) => void;
}

/** Route (a shortest path between two cards) and trace (what a card reaches). */
export function useRouteTrace({ selectedId, graphMode, nodes, notify, notifyError }: RouteDeps) {
  /** Route mode: the start node while waiting for a target click. */
  const [routeFrom, setRouteFrom] = useState<string | null>(null);
  const [routePath, setRoutePath] = useState<string[] | null>(null);
  const routeNodes = useMemo(() => new Set(routePath ?? []), [routePath]);
  const routeEdges = useMemo(() => pathEdgeKeys(routePath ?? []), [routePath]);
  const [traceOrder, setTraceOrder] = useState<string[]>([]);
  /** Edges the active trace walked; `null` when no trace is shown. */
  const [traceEdges, setTraceEdges] = useState<Set<string> | null>(null);

  /** Route: the next clicked node is the target; a second press cancels. */
  function toggleRoute() {
    if (routeFrom) {
      setRouteFrom(null);
      return;
    }
    setRoutePath(null);
    setRouteFrom(selectedId);
    notify('Route: click the target node.');
  }

  /** "Route to…" from a card's menu: the next clicked card is the target. */
  function startRoute(from: string) {
    setRoutePath(null);
    setRouteFrom(from);
    notify('Route: click the target node.');
  }

  /** "Route between the two" of a selection. */
  function showRoute(path: string[] | null) {
    setRoutePath(path);
    notify(path ? `Route: ${path.length - 1} hop(s)` : 'No route between those nodes.');
  }

  function clearTrace() {
    setTraceOrder([]);
    setTraceEdges(null);
  }

  async function runTrace(from: string | null = selectedId) {
    if (!from) return;
    try {
      const res = await api.trace(from, graphMode);
      setTraceOrder(res.order);
      setTraceEdges(new Set(res.edges.map(edgeKey)));
      notify(`Trace: ${res.order.length} nodes from ${nodes.find((n) => n.id === from)?.title ?? from}`);
    } catch (e) {
      notifyError(e);
    }
  }

  return { routeFrom, setRouteFrom, routePath, setRoutePath, routeNodes, routeEdges, traceOrder, traceEdges, toggleRoute, startRoute, showRoute, clearTrace, runTrace };
}
