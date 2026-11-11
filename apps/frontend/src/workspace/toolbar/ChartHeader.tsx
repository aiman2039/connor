import type { ReactNode } from 'react';

import type { EdgeMark } from '../../api/types.js';
import { SHOW_MARKS, zoomPercent } from './headerModel.js';

interface Props {
  title: string;
  /** `N components · N layers · N edges · N not in spec`, or the footer text in other views. */
  summary: string;
  /** The chart search (`Find a component…`). */
  search: ReactNode;
}

/** The chart header (#663): title and summary, and the search. */
export function ChartHeader({ title, summary, search }: Props) {
  return (
    <div className="chart-head">
      <div className="chart-head-title">
        <h1>{title}</h1>
        <span className="chart-summary">{summary}</span>
      </div>
      <div className="chart-head-tools">{search}</div>
    </div>
  );
}

/** Show edges by mark (declared, in code, runtime): in the Edges menu. */
export function MarkToggles({ shown, enabled, onToggle }: { shown: ReadonlySet<EdgeMark>; enabled: boolean; onToggle: (mark: EdgeMark) => void }) {
  return (
    <div className="show-edges" role="group" aria-label="Show edges">
      {SHOW_MARKS.map((m) => {
        const on = shown.has(m.mark);
        return (
          <button
            key={m.mark}
            className={`mark-toggle mark-toggle-${m.mark}${on ? ' on' : ''}`}
            aria-pressed={on}
            disabled={!enabled}
            title={enabled ? m.title : 'Edge marks are known in the components view'}
            onClick={() => onToggle(m.mark)}
          >
            <span className="mark-swatch" aria-hidden="true" />
            {m.label}
          </button>
        );
      })}
    </div>
  );
}

/** Fit and zoom, floating on the chart's corner. */
export function ZoomControls({ value, onFit, onIn, onOut, onReset }: { value: number; onFit: () => void; onIn: () => void; onOut: () => void; onReset: () => void }) {
  return (
    <div className="zoom-group canvas-zoom" role="group" aria-label="Zoom">
      <button className="zoom-fit" title="Fit the chart in view" onClick={onFit}>
        Fit
      </button>
      <button className="icon" title="Zoom out" aria-label="Zoom out" onClick={onOut}>
        −
      </button>
      <button className="zoom-value mono" title="Zoom to 100%" onClick={onReset}>
        {zoomPercent(value)}
      </button>
      <button className="icon" title="Zoom in" aria-label="Zoom in" onClick={onIn}>
        +
      </button>
    </div>
  );
}
