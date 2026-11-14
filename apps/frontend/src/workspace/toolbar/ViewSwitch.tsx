import type { ReactNode } from 'react';

import type { GraphMode } from '../../api/types.js';
import { Popover } from '../../ui/Popover.js';
import { useUiMode } from '../../ui/uiMode.js';
import { modeLabel } from './ToolbarNav.js';

/** A graph view the user can pick. Files are in the file explorer (the left panel), so
 *  the chart has no files view. */
export type GraphView = Extract<GraphMode, 'components' | 'functions'>;

export const GRAPH_VIEWS: readonly GraphView[] = ['components', 'functions'];

/** One plain line per view, shown in the view dropdown. */
const VIEW_DETAIL: Record<GraphView, string> = {
  components: 'the main parts',
  functions: 'every function',
};

export function viewLabel(view: GraphView): string {
  return modeLabel(view);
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
  /** Which cards show (role, outside components). */
  show?: ReactNode;
  /** The Layout rows (direction, spacing, arrows, detail, Arrange). */
  layout?: ReactNode;
  /** Filters are on (a role): the button is marked. */
  filtered?: boolean;
}

/** The View menu: one dropdown for how the chart looks: the graph view, the edges to draw,
 *  and the layout. Its button names the view (`View: Components`). */
export function ViewSwitch({ view, onView, deps, data, tree, toggleDeps, toggleData, toggleTree, marks, show, layout, filtered = false }: Props) {
  // Simple mode keeps the components map; the view menu returns when another view is on.
  const { mode } = useUiMode();
  if (mode === 'simple' && view === 'components') return null;
  return (
    <Popover label={`View: ${viewLabel(view)}`} className="view-menu" on={filtered} title={filtered ? 'How the chart looks; a filter is on' : 'How the chart looks: the view, the cards and edges shown, and the layout'} alignRight>
      <div className="popover-label">View</div>
      <div className="seg" role="group" aria-label="Graph view">
        {GRAPH_VIEWS.map((v) => (
          <button key={v} className={view === v ? 'on' : ''} aria-pressed={view === v} title={`${viewLabel(v)}: ${VIEW_DETAIL[v]}`} onClick={() => view !== v && onView(v)}>
            {viewLabel(v)}
          </button>
        ))}
      </div>
      <div className="popover-label">Edges</div>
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
      {marks}
      {show && (
        <>
          <div className="popover-label">Show</div>
          {show}
        </>
      )}
      {layout && (
        <>
          <div className="popover-label">Layout</div>
          {layout}
        </>
      )}
    </Popover>
  );
}
