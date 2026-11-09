import type { Node, NodeProps } from '@xyflow/react';
import type { CheckCycle } from '../api/types.js';
import { cycleHulls } from './chartView.js';

/** Background frame around the components of one top-level folder. */
export function FrameNode({ data }: NodeProps) {
  return (
    <div className="chart-frame">
      <span>{(data as { label: string }).label}</span>
    </div>
  );
}

/** Frame nodes that outline each dependency cycle behind its cards. */
export function cycleHullNodes(
  cycles: readonly CheckCycle[],
  cards: readonly Node[],
  size: { width: number; height: number },
): Node[] {
  if (cycles.length === 0) return [];
  const boxes = cards.map((n) => ({ folder: (n.data as { folder: string }).folder, x: n.position.x, y: n.position.y }));
  return cycleHulls(cycles, boxes, size).map((h) => ({
    id: h.id,
    type: 'frame',
    className: 'cycle-hull',
    position: { x: h.x, y: h.y },
    style: { width: h.width, height: h.height },
    width: h.width,
    height: h.height,
    data: { label: h.label },
    selectable: false,
    draggable: false,
    focusable: false,
    zIndex: -1,
  }));
}
