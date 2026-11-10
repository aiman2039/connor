import type { GraphMode } from '../../api/types.js';
import { Icon } from '../../ui/Icon.js';
import type { TrailEntry } from '../trail.js';

/** The view's name for the root crumb. */
export function modeLabel(mode: GraphMode): string {
  return mode === 'files' ? 'Files' : mode === 'functions' ? 'Functions' : 'Components';
}

interface Props {
  drawerOpen: boolean;
  toggleDrawer: () => void;
  trail: TrailEntry[];
  onHome: () => void;
  onCrumb: (index: number) => void;
  graphMode: GraphMode;
  /** The selected card's open action (`Drill in`, `Open file`), or null. */
  drill: { label: string; onOpen: () => void } | null;
}

/** The left toolbar group: the drawer toggle, the breadcrumb and the drill-in button. */
export function ToolbarNav({ drawerOpen, toggleDrawer, trail, onHome, onCrumb, graphMode, drill }: Props) {
  return (
    <div className="toolbar-group toolbar-nav">
      <button
        className={`icon ghost${drawerOpen ? ' on' : ''}`}
        onClick={toggleDrawer}
        title={drawerOpen ? 'Hide the left panel (files, threads, rules)' : 'Show the left panel'}
        aria-label="Toggle sidebar"
      >
        <Icon name="panelLeft" />
      </button>
      <nav className="crumbs" aria-label="Breadcrumb">
        <button
          className={`crumb crumb-home${trail.length === 1 ? ' active' : ''}`}
          title="Home: top-level components, clear the selection and fit the view"
          aria-label="Home"
          onClick={onHome}
        >
          <Icon name="home" />
        </button>
        {trail.length > 3 && <span className="crumb-sep">› …</span>}
        {trail.map((entry, index) => {
          if (index === 0 || (trail.length > 3 && index < trail.length - 2)) return null;
          const isLast = index === trail.length - 1;
          return (
            <span key={`${entry.path}-${index}`} className="crumb-slot">
              <span className="crumb-sep">›</span>
              <button className={`crumb${isLast ? ' active' : ' current-path'}`} title={entry.path} onClick={() => onCrumb(index)}>
                {entry.label}
              </button>
            </span>
          );
        })}
      </nav>
      {trail.length === 1 && <span className="crumb-root wide-only">{modeLabel(graphMode)}</span>}
      {drill && (
        <button className="drill" title={drill.label} aria-label={drill.label} onClick={drill.onOpen}>
          <Icon name="drill" />
          <span className="wide-only">{drill.label}</span>
        </button>
      )}
    </div>
  );
}
