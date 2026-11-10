import type { ReactNode } from 'react';

import type { EdgeMark } from '../../api/types.js';
import { SHOW_MARKS, zoomPercent } from './headerModel.js';

interface Props {
  title: string;
  /** `N components · N layers · N edges · N not in spec`, or the footer text in other views. */
  summary: string;
  /** Threads / Chart: the thread list (left panel) or the chart alone. */
  threads: { count: number; on: boolean; onThreads: () => void; onChart: () => void };
  /** The chart search (`Find a component…`). */
  search: ReactNode;
  marks: { shown: ReadonlySet<EdgeMark>; enabled: boolean; onToggle: (mark: EdgeMark) => void };
  zoom: { value: number; enabled: boolean; onFit: () => void; onIn: () => void; onOut: () => void; onReset: () => void };
}

/** The chart header (#663): title and summary, Threads / Chart, search, Show edges, Fit and zoom. */
export function ChartHeader({ title, summary, threads, search, marks, zoom }: Props) {
  return (
    <div className="chart-head">
      <div className="chart-head-title">
        <h1>{title}</h1>
        <span className="chart-summary">{summary}</span>
      </div>
      <div className="chart-head-tools">
        <div className="seg" role="group" aria-label="Threads or chart">
          <button className={threads.on ? 'on' : ''} aria-pressed={threads.on} title="Show the thread list" onClick={threads.onThreads}>
            Threads{threads.count > 0 && <span className="seg-count">{threads.count}</span>}
          </button>
          <button className={threads.on ? '' : 'on'} aria-pressed={!threads.on} title="Show the chart" onClick={threads.onChart}>
            Chart
          </button>
        </div>
        {search}
        <div className="show-edges" role="group" aria-label="Show edges">
          <span className="show-edges-label">Show edges</span>
          {SHOW_MARKS.map((m) => {
            const on = marks.shown.has(m.mark);
            return (
              <button
                key={m.mark}
                className={`mark-toggle mark-toggle-${m.mark}${on ? ' on' : ''}`}
                aria-pressed={on}
                disabled={!marks.enabled}
                title={marks.enabled ? m.title : 'Edge marks are known in the components view'}
                onClick={() => marks.onToggle(m.mark)}
              >
                <span className="mark-swatch" aria-hidden="true" />
                {m.label}
              </button>
            );
          })}
        </div>
        <div className="zoom-group" role="group" aria-label="Zoom">
          <button className="zoom-fit" disabled={!zoom.enabled} title="Fit the chart in view" onClick={zoom.onFit}>
            Fit
          </button>
          <button className="icon" disabled={!zoom.enabled} title="Zoom out" aria-label="Zoom out" onClick={zoom.onOut}>
            −
          </button>
          <button className="zoom-value mono" disabled={!zoom.enabled} title="Zoom to 100%" onClick={zoom.onReset}>
            {zoomPercent(zoom.value)}
          </button>
          <button className="icon" disabled={!zoom.enabled} title="Zoom in" aria-label="Zoom in" onClick={zoom.onIn}>
            +
          </button>
        </div>
      </div>
    </div>
  );
}
