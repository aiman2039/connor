import type { ELK as ElkInstance } from 'elkjs/lib/elk-api.js';
import { DENSE_CARD } from './density.js';
import type { FlowEdge, FlowNode } from './types.js';

/** ELK is most of the bundle; load it on the first layout, not at page load. */
let elkPromise: Promise<ElkInstance> | null = null;
function loadElk(): Promise<ElkInstance> {
  elkPromise ??= import('elkjs/lib/elk.bundled.js').then(({ default: ELK }) => new ELK());
  return elkPromise;
}

/** Card width in BriefNode (CSS); measured sizes win when known. */
const NODE_WIDTH = 228;

export type Spacing = 'compact' | 'normal' | 'wide';

/** ELK spacing for each setting. Wide also bundles parallel edges to cut crossings. */
export function spacingOptions(spacing: Spacing): Record<string, string> {
  const k = spacing === 'compact' ? 0.7 : spacing === 'wide' ? 1.6 : 1;
  const px = (n: number) => String(Math.round(n * k));
  return {
    'elk.spacing.componentComponent': px(80),
    'elk.spacing.nodeNode': px(56),
    'elk.spacing.edgeNode': px(24),
    'elk.spacing.edgeEdge': px(12),
    'elk.layered.spacing.nodeNodeBetweenLayers': px(96),
    'elk.layered.spacing.edgeNodeBetweenLayers': px(36),
    'elk.layered.spacing.edgeEdgeBetweenLayers': px(16),
    'elk.layered.mergeEdges': spacing === 'wide' ? 'true' : 'false',
  };
}

/** Dense levels: small cards, close layers. React Flow draws its own curved edges, so ELK
 *  routes polylines (no orthogonal edge channels between layers) and network-simplex node
 *  placement keeps layers narrow. */
export function denseOptions(spacing: Spacing, direction: 'DOWN' | 'RIGHT' = 'DOWN'): Record<string, string> {
  const k = spacing === 'compact' ? 0.7 : spacing === 'wide' ? 1.6 : 1;
  const px = (n: number) => String(Math.round(n * k));
  return {
    'elk.edgeRouting': 'POLYLINE',
    'elk.layered.nodePlacement.strategy': 'NETWORK_SIMPLEX',
    'elk.spacing.nodeNode': px(28),
    'elk.spacing.edgeNode': px(8),
    'elk.spacing.edgeEdge': px(4),
    // Left-right: edge labels sit between the columns, so the columns need more room.
    'elk.layered.spacing.nodeNodeBetweenLayers': px(direction === 'RIGHT' ? 110 : 60),
    'elk.layered.spacing.edgeNodeBetweenLayers': px(8),
    'elk.layered.spacing.edgeEdgeBetweenLayers': px(4),
  };
}

function heightFor(node: FlowNode): number {
  if (node.kind === 'folder') return 112;
  if (node.kind === 'file') return 100;
  return 88;
}

export type SavedPositions = Map<string, { x: number; y: number }>;

/**
 * Deterministic layout: sorted input, fixed ELK seed, saved positions win.
 * Only nodes without a saved position are placed by ELK.
 */
export async function layoutWithElk(
  nodes: FlowNode[],
  edges: FlowEdge[],
  direction: 'DOWN' | 'RIGHT' = 'DOWN',
  saved?: SavedPositions,
  opts: {
    spacing?: Spacing;
    sizes?: Map<string, { width: number; height: number }>;
    /** Dense level: small fixed-size cards and tighter spacing (see `density.ts`). */
    dense?: boolean;
  } = {},
): Promise<Map<string, { x: number; y: number }>> {
  const spacing = opts.spacing ?? 'normal';
  // Real card sizes (never smaller than the estimate, so zoomed-out compact cards do not
  // pack the layout tighter than the full cards).
  const size = (n: FlowNode) => {
    if (opts.dense) return DENSE_CARD;
    const m = opts.sizes?.get(n.id);
    return { width: Math.max(m?.width ?? 0, NODE_WIDTH), height: Math.max(m?.height ?? 0, heightFor(n)) };
  };
  const sortedNodes = [...nodes].sort((a, b) => a.id.localeCompare(b.id));
  const nodeIds = new Set(sortedNodes.map((n) => n.id));
  const validEdges = edges
    .filter((e) => nodeIds.has(e.from) && nodeIds.has(e.to) && e.from !== e.to)
    .sort((a, b) =>
      `${a.from} ${a.to} ${a.kind ?? ''}`.localeCompare(`${b.from} ${b.to} ${b.kind ?? ''}`),
    );

  const graph = {
    id: 'connor-root',
    layoutOptions: {
      'elk.algorithm': 'layered',
      'elk.direction': direction,
      'elk.randomSeed': '1',
      'elk.edgeRouting': 'ORTHOGONAL',
      'elk.separateConnectedComponents': 'true',
      ...spacingOptions(spacing),
      'elk.layered.nodePlacement.strategy': 'BRANDES_KOEPF',
      'elk.layered.crossingMinimization.strategy': 'LAYER_SWEEP',
      'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
      ...(opts.dense ? denseOptions(spacing, direction) : {}),
    },
    children: sortedNodes.map((n) => ({ id: n.id, ...size(n) })),
    edges: validEdges.map((e, idx) => ({
      id: `e-${idx}-${e.from}-${e.to}`,
      sources: [e.from],
      targets: [e.to],
    })),
  };

  const elk = await loadElk();
  const laidOut = await elk.layout(graph);
  const positions = new Map<string, { x: number; y: number }>();
  for (const child of laidOut.children ?? []) {
    positions.set(child.id, {
      x: Math.round(child.x ?? 0),
      y: Math.round(child.y ?? 0),
    });
  }
  // Saved positions are truth; ELK only places new nodes.
  if (saved) {
    for (const [id, pos] of saved) {
      if (positions.has(id)) positions.set(id, pos);
    }
  }
  return positions;
}
