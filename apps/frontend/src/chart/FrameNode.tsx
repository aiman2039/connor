import type { NodeProps } from '@xyflow/react';

/** Background frame around the components of one top-level folder. */
export function FrameNode({ data }: NodeProps) {
  return (
    <div className="chart-frame">
      <span>{(data as { label: string }).label}</span>
    </div>
  );
}
