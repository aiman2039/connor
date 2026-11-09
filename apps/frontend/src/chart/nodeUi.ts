import type { FlowNode, NodeStatus } from '../api/types.js';

/** A chart node's state in the browser. */
export interface NodeUi {
  status: NodeStatus;
  comments: string[];
}

export const freshUi = (status: NodeStatus = 'draft'): NodeUi => ({ status, comments: [] });

/** `prev` updated from a loaded node: the saved status wins, except over a local lock. */
export function syncedUi(prev: NodeUi | undefined, node: Pick<FlowNode, 'status'>): NodeUi {
  if (!prev) return freshUi(node.status);
  return prev.status === 'locked' ? prev : { ...prev, status: node.status };
}
