import type { NodeDetail } from '../chart/BriefNode.js';
import type { EdgeShape } from '../chart/density.js';
import type { Spacing } from '../chart/layout.js';
import { Popover } from '../ui/Popover.js';
import { writeStored } from '../ui/safeStorage.js';

/** Saves a layout choice for this browser. */
function remember(key: string, value: string) {
  try {
    writeStored(key, value);
  } catch {
    // Not remembered in private mode.
  }
}

interface Props {
  layoutDir: 'DOWN' | 'RIGHT';
  setLayoutDir: (dir: 'DOWN' | 'RIGHT') => void;
  spacing: Spacing;
  setSpacing: (spacing: Spacing) => void;
  edgeShape: EdgeShape;
  setEdgeShape: (shape: EdgeShape) => void;
  nodeDetail: NodeDetail;
  setNodeDetail: (detail: NodeDetail) => void;
  onArrange: () => void;
  onReset: () => void;
}

/** The Layout popover: direction, spacing, arrow shape, card detail, Arrange and Reset. */
export function LayoutPopover({ layoutDir, setLayoutDir, spacing, setSpacing, edgeShape, setEdgeShape, nodeDetail, setNodeDetail, onArrange, onReset }: Props) {
  return (
    <Popover label="Layout" title="Arrange the chart" alignRight>
      <div className="popover-rows">
        <div className="popover-row">
          <span className="muted">Direction</span>
          <div className="seg" role="group" aria-label="Direction">
            <button className={layoutDir === 'DOWN' ? 'on' : ''} onClick={() => setLayoutDir('DOWN')}>
              ↓ Top-down
            </button>
            <button className={layoutDir === 'RIGHT' ? 'on' : ''} onClick={() => setLayoutDir('RIGHT')}>
              → Left-right
            </button>
          </div>
        </div>
        <div className="popover-row">
          <span className="muted">Spacing</span>
          <div className="seg" role="group" aria-label="Spacing">
            {(['compact', 'normal', 'wide'] as const).map((v) => (
              <button
                key={v}
                className={spacing === v ? 'on' : ''}
                title={v === 'wide' ? 'More room between nodes and edges; bundles parallel edges' : undefined}
                onClick={() => {
                  setSpacing(v);
                  remember('connor.spacing', v);
                }}
              >
                {v[0]!.toUpperCase() + v.slice(1)}
              </button>
            ))}
          </div>
        </div>
        <div className="popover-row">
          <span className="muted">Arrows</span>
          <div className="seg" role="group" aria-label="Arrows">
            {(
              [
                ['auto', 'Auto', 'Right angles, routed around the cards'],
                ['right', 'Right-angled', 'Always right angles'],
                ['curved', 'Curved', 'Always curves'],
              ] as const
            ).map(([v, label, hint]) => (
              <button
                key={v}
                className={edgeShape === v ? 'on' : ''}
                title={hint}
                onClick={() => {
                  setEdgeShape(v);
                  remember('connor.edgeShape', v);
                }}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        <div className="popover-row">
          <span className="muted">Node detail</span>
          <div className="seg" role="group" aria-label="Node detail">
            {(
              [
                ['auto', 'Auto', 'Full cards; only titles when zoomed out below 60%'],
                ['full', 'Full', 'Always show the whole card'],
                ['names', 'Names', 'Always show only the title'],
              ] as const
            ).map(([v, label, hint]) => (
              <button
                key={v}
                className={nodeDetail === v ? 'on' : ''}
                title={hint}
                onClick={() => {
                  setNodeDetail(v);
                  remember('connor.nodeDetail', v);
                }}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        <div className="popover-row">
          <button onClick={onArrange} title="Lay out again; moved nodes stay where you put them">
            Arrange
          </button>
          <button onClick={onReset} title="Forget moved and saved positions, then lay out fresh (removes overlaps)">
            Reset positions
          </button>
        </div>
      </div>
    </Popover>
  );
}
