import type { ReactNode } from 'react';

import type { GraphMode } from '../../api/types.js';
import { Popover } from '../../ui/Popover.js';
import { Select } from '../../ui/Select.js';
import { modeLabel } from './ToolbarNav.js';

/** A graph view: a graph mode, or the dependency matrix (it replaces the chart). */
export type GraphView = GraphMode | 'matrix';

export const GRAPH_VIEWS: readonly GraphView[] = ['components', 'matrix', 'files', 'functions'];

/** The view shown: the matrix is on only in the components mode. */
export function graphView(graphMode: GraphMode, matrixOn: boolean): GraphView {
  return matrixOn && graphMode === 'components' ? 'matrix' : graphMode;
}

export function viewLabel(view: GraphView): string {
  return view === 'matrix' ? 'Matrix' : modeLabel(view);
}

interface Props {
  view: GraphView;
  onView: (view: GraphView) => void;
  deps: boolean;
  data: boolean;
  tree: boolean;
  toggleDeps: () => void;
  toggleData: () => void;
  toggleTree: () => void;
  /** Show edges by mark (declared, in code, runtime). */
  marks?: ReactNode;
}

/** The graph view (a select on narrow screens, buttons on wide ones) and the edge kinds. */
export function ViewSwitch({ view, onView, deps, data, tree, toggleDeps, toggleData, toggleTree, marks }: Props) {
  return (
    <>
      <Select<GraphView>
        className="graph-select"
        value={view}
        aria-label="Graph view"
        options={GRAPH_VIEWS.map((v) => ({ value: v, label: viewLabel(v) }))}
        onChange={onView}
      />
      <div className="seg graph-seg" role="group" aria-label="Graph view">
        {GRAPH_VIEWS.map((v) => (
          <button
            key={v}
            className={view === v ? 'on' : ''}
            aria-pressed={view === v}
            title={v === 'matrix' ? 'Dependency matrix of all components' : undefined}
            onClick={() => onView(v)}
          >
            {viewLabel(v)}
          </button>
        ))}
      </div>
      <Popover label="Edges" title="Edge kinds (dependencies, data flow, folder tree) and marks (declared, in code, runtime)">
        <div className="popover-label">Kinds</div>
        <div className="seg" role="group" aria-label="Edge kinds">
          <button className={deps ? 'on' : ''} aria-pressed={deps} onClick={toggleDeps}>
            Deps
          </button>
          <button className={data ? 'on' : ''} aria-pressed={data} onClick={toggleData}>
            Data
          </button>
          <button className={tree ? 'on' : ''} aria-pressed={tree} onClick={toggleTree}>
            Tree
          </button>
        </div>
        {marks && (
          <>
            <div className="popover-label">Show</div>
            {marks}
          </>
        )}
      </Popover>
    </>
  );
}
