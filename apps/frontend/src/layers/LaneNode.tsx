import { backdropNode } from '../chart/FrameNode.js';
import { laneLabel, type Lane } from './lanes.js';

/** The chart node of one lane (type `lane`): behind the cards, never selected or moved. */
export function laneRfNode(lane: Lane, direction: 'DOWN' | 'RIGHT') {
  return backdropNode({ id: lane.id, type: 'lane', x: lane.x, y: lane.y, width: lane.width, height: lane.height, data: { lane, direction }, zIndex: -2 });
}

/** A layer lane: the layer's name with `L<n>` and its card count, and a dashed line
 *  between it and the lane before. */
export function LaneNode({ data }: { data: unknown }) {
  const { lane, direction } = data as { lane: Lane; direction: 'DOWN' | 'RIGHT' };
  const label = laneLabel(lane);
  return (
    <div className={`chart-lane${lane.first ? ' first' : ''}${direction === 'RIGHT' ? ' across' : ''}`}>
      <div className="chart-lane-label" title={lane.name ? `Layer ${lane.name}: ${lane.count} on this level` : `${lane.count} with no layer`}>
        <span>{label.name}</span>
        {label.detail}
      </div>
    </div>
  );
}
