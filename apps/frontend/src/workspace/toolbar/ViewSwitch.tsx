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

/** One plain line per view, shown in the view dropdown. */
const VIEW_DETAIL: Record<GraphView, string> = {
  components: 'the main parts',
  matrix: 'a table: who uses whom',
  files: 'every file',
  functions: 'every function',
};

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

/** The graph view (one labelled dropdown) and the edge kinds. */
export function ViewSwitch({ view, onView, deps, data, tree, toggleDeps, toggleData, toggleTree, marks }: Props) {
  return (
    <>
      <Select<GraphView>
        className="graph-select"
        value={view}
        aria-label="Graph view"
        title="View: what the chart shows"
        prefix="View: "
        options={GRAPH_VIEWS.map((v) => ({ value: v, label: viewLabel(v), detail: VIEW_DETAIL[v] }))}
        onChange={onView}
      />
      <Popover label="Edges" title="Which links (edges) to draw: kinds (dependencies, data flow, folder tree) and marks (declared, in code, runtime)">
        <div className="popover-label">Kinds</div>
        <div className="seg" role="group" aria-label="Edge kinds">
          <button className={deps ? 'on' : ''} aria-pressed={deps} title="Dependencies: which part uses which" onClick={toggleDeps}>
            Deps
          </button>
          <button className={data ? 'on' : ''} aria-pressed={data} title="Data flow: where data goes" onClick={toggleData}>
            Data
          </button>
          <button className={tree ? 'on' : ''} aria-pressed={tree} title="Folder tree: which folder holds which" onClick={toggleTree}>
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
