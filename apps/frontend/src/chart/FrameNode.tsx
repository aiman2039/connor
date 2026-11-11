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
  return cycleHulls(cycles, boxes, size).map((h) => backdropNode({ ...h, type: 'frame', className: 'cycle-hull', data: { label: h.label }, zIndex: -1 }));
}

/** A box drawn behind the cards: a folder frame, a cycle hull or a layer lane. */
export interface Backdrop {
  id: string;
  type: string;
  x: number;
  y: number;
  width: number;
  height: number;
  data: Record<string, unknown>;
  zIndex: number;
  className?: string;
}

/** The chart node of a backdrop: behind the cards, never selected or moved.
 *  Its size is known, so it is given as `measured` (#763). React Flow runs a queued
 *  `fitView` only once every node is measured, and the chart renders only the nodes
 *  on screen: an unmeasured backdrop off screen held every later fit (the Fit button,
 *  the fit after a drill-in) until a reload. */
export function backdropNode(b: Backdrop): Node {
  return {
    id: b.id,
    type: b.type,
    className: b.className,
    position: { x: b.x, y: b.y },
    style: { width: b.width, height: b.height },
    width: b.width,
    height: b.height,
    measured: { width: b.width, height: b.height },
    data: b.data,
    selectable: false,
    draggable: false,
    focusable: false,
    zIndex: b.zIndex,
  };
}
