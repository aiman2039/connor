import type { GraphMode } from '../api/types.js';
import { Popover } from '../ui/Popover.js';
import { Select } from '../ui/Select.js';
import { modeLabel } from './ToolbarNav.js';

const MODES: GraphMode[] = ['files', 'functions', 'components'];

interface Props {
  graphMode: GraphMode;
  onMode: (mode: GraphMode) => void;
  deps: boolean;
  data: boolean;
  tree: boolean;
  toggleDeps: () => void;
  toggleData: () => void;
  toggleTree: () => void;
}

/** The graph view (a select on narrow screens, buttons on wide ones) and the edge layers. */
export function ViewSwitch({ graphMode, onMode, deps, data, tree, toggleDeps, toggleData, toggleTree }: Props) {
  return (
    <>
      <Select<GraphMode>
        className="graph-select"
        value={graphMode}
        aria-label="Graph view"
        options={MODES.map((m) => ({ value: m, label: modeLabel(m) }))}
        onChange={onMode}
      />
      <div className="seg graph-seg" role="group" aria-label="Graph view">
        {MODES.map((m) => (
          <button key={m} className={graphMode === m ? 'on' : ''} onClick={() => onMode(m)}>
            {modeLabel(m)}
          </button>
        ))}
      </div>
      <Popover label="Layers" title="Edge layers">
        <div className="seg" role="group" aria-label="Edge layers">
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
      </Popover>
    </>
  );
}
