import type { ELK as ElkInstance } from 'elkjs/lib/elk-api.js';
import type { FlowEdge, FlowNode } from './types.js';

/** ELK is most of the bundle; load it on the first layout, not at page load. */
let elkPromise: Promise<ElkInstance> | null = null;
function loadElk(): Promise<ElkInstance> {
  elkPromise ??= import('elkjs/lib/elk.bundled.js').then(({ default: ELK }) => new ELK());
  return elkPromise;
}

const NODE_WIDTH = 210;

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
): Promise<Map<string, { x: number; y: number }>> {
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
      'elk.spacing.componentComponent': '80',
      'elk.spacing.nodeNode': '56',
      'elk.layered.spacing.nodeNodeBetweenLayers': '96',
      'elk.layered.spacing.edgeNodeBetweenLayers': '36',
      'elk.layered.nodePlacement.strategy': 'BRANDES_KOEPF',
      'elk.layered.crossingMinimization.strategy': 'LAYER_SWEEP',
      'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
    },
    children: sortedNodes.map((n) => ({
      id: n.id,
      width: NODE_WIDTH,
      height: heightFor(n),
    })),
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
