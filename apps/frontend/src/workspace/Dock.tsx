import type { ReactNode } from 'react';
import type { BlockedTarget } from '../api/types.js';
import { displayScope } from '../chart/chartView.js';
import { Resizer } from '../ui/Resizer.js';

export type RightTab = 'queue' | 'agent' | 'inspector' | 'claims';

/** The tab a chart pick (node or edge) shows: the Inspector, unless the Agent tab is open
 * on a thread that waits for an approval (the pick must not hide the question). */
export function inspectorTab(current: RightTab, agentBlocked: boolean): RightTab {
  return current === 'agent' && agentBlocked ? 'agent' : 'inspector';
}

const TABS: { id: RightTab; label: string }[] = [
  { id: 'queue', label: 'Queue' },
  { id: 'agent', label: 'Agent' },
  { id: 'inspector', label: 'Inspector' },
  { id: 'claims', label: 'Claims' },
];

interface Props {
  open: boolean;
  tab: RightTab;
  setTab: (tab: RightTab) => void;
  resize: { width: number; onResize: (w: number) => void; onCommit: () => void; onReset: () => void };
  queueCount: number;
  /** A queue submit that wrote outside the scope, waiting for a decision; null for none. */
  blocked: BlockedTarget | null;
  onAllowOnce: (target: string) => void;
  onWiden: (target: string) => void;
  onDeny: () => void;
  /** The open tab's content. */
  children: ReactNode;
}

/** The right dock: its tabs, the out-of-scope banner, and the open tab. */
export function Dock({ open, tab, setTab, resize, queueCount, blocked, onAllowOnce, onWiden, onDeny, children }: Props) {
  return (
    <aside className="dock" hidden={!open}>
      <Resizer side="right" label="Resize the right panel" {...resize} />
      <div className="dock-tabs">
        {TABS.map((t) => (
          <button key={t.id} className={tab === t.id ? 'active' : ''} onClick={() => setTab(t.id)}>
            {t.label}
            {t.id === 'queue' && <span className="tab-count">{queueCount}</span>}
          </button>
        ))}
      </div>

      <div className={`dock-body${tab === 'agent' ? ' agent-body' : ''}`}>
        {blocked && (
          <div className="card approval-banner">
            <h3>Out-of-scope write blocked</h3>
            <p>
              <code>{blocked.targetPath}</code>
            </p>
            <p>
              {blocked.reason} Scope: {displayScope(blocked.activeScope)}.
            </p>
            <div className="row">
              <button className="primary" onClick={() => onAllowOnce(blocked.targetPath)}>
                Allow once
              </button>
              <button onClick={() => onWiden(blocked.targetPath)}>Widen scope</button>
              <button className="danger" onClick={onDeny}>
                Deny
              </button>
            </div>
          </div>
        )}

        {children}
      </div>
    </aside>
  );
}
