import type { EdgeMark } from '../api/types.js';
import { GAP_TEXT, MARKS, markGap } from './marks.js';

/** Edge inspector section: where the edge is known from (declared, in code, seen at
 *  runtime), and the gap when declared and in code disagree. Nothing for an edge with no
 *  marks (files and functions modes). */
export function EdgeMarks({ marks, traceLoaded }: { marks: ReadonlySet<EdgeMark>; traceLoaded: boolean }) {
  if (marks.size === 0) return null;
  const gap = markGap(marks);
  return (
    <div className="inspector-section edge-marks">
      <h4>Known from</h4>
      <div className="edge-mark-list">
        {MARKS.map(({ mark, label, hint }) => {
          const on = marks.has(mark);
          // Without a trace, "not seen at runtime" says nothing.
          const unknown = mark === 'runtime' && !on && !traceLoaded;
          return (
            <span key={mark} className={`status edge-mark ${on ? 'mark-on' : 'mark-off'}`} title={unknown ? 'No runtime trace imported' : hint}>
              {on ? label : unknown ? `${label}: no trace` : `not ${label}`}
            </span>
          );
        })}
      </div>
      {gap && <p className="edge-mark-gap">Gap: {GAP_TEXT[gap]}</p>}
    </div>
  );
}
