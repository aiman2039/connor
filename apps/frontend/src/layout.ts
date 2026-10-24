import ELK from 'elkjs/lib/elk.bundled.js';
import type { FlowEdge, FlowNode } from './types.js';

const elk = new ELK();

const NODE_WIDTH = 210;

function heightFor(node: FlowNode): number {
  if (node.kind === 'folder') return 112;
  if (node.kind === 'file') return 100;
  return 88;
}

export async function layoutWithElk(
  nodes: FlowNode[],
  edges: FlowEdge[],
  direction: 'DOWN' | 'RIGHT' = 'DOWN',
): Promise<Map<string, { x: number; y: number }>> {
  const nodeIds = new Set(nodes.map((n) => n.id));
  const validEdges = edges.filter(
    (e) => nodeIds.has(e.from) && nodeIds.has(e.to) && e.from !== e.to,
  );

  const graph = {
    id: 'connor-root',
    layoutOptions: {
      'elk.algorithm': 'layered',
      'elk.direction': direction,
      'elk.edgeRouting': 'ORTHOGONAL',
      'elk.spacing.nodeNode': '56',
      'elk.layered.spacing.nodeNodeBetweenLayers': '96',
      'elk.layered.spacing.edgeNodeBetweenLayers': '36',
      'elk.layered.nodePlacement.strategy': 'BRANDES_KOEPF',
      'elk.layered.crossingMinimization.strategy': 'LAYER_SWEEP',
    },
    children: nodes.map((n) => ({
      id: n.id,
      width: NODE_WIDTH,
      height: heightFor(n),
    })),
    edges: validEdges.map((e, idx) => ({
      id: `e-${e.from}-${e.to}-${idx}`,
      sources: [e.from],
      targets: [e.to],
    })),
  };

  const laidOut = await elk.layout(graph);
  const positions = new Map<string, { x: number; y: number }>();
  for (const child of laidOut.children ?? []) {
    positions.set(child.id, {
      x: Math.round(child.x ?? 0),
      y: Math.round(child.y ?? 0),
    });
  }
  return positions;
}
