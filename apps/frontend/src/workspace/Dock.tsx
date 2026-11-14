import type { ReactNode } from 'react';
import type { BlockedTarget } from '../api/types.js';
import { displayScope } from '../chart/chartView.js';
import { Resizer } from '../ui/Resizer.js';
import { useUiMode } from '../ui/uiMode.js';
import { word } from '../ui/words.js';

export type RightTab = 'queue' | 'agent' | 'inspector' | 'claims' | 'plan';

/** The tab a chart pick (node or edge) shows: the Inspector, unless the Agent tab is open
 * on a thread that waits for an approval (the pick must not hide the question). */
export function inspectorTab(current: RightTab, agentBlocked: boolean): RightTab {
  if (current === 'plan') return 'plan';
  return current === 'agent' && agentBlocked ? 'agent' : 'inspector';
}

/** The dock's two tabs; each holds a main view and a secondary one (Agent: the thread's
 * queue; Inspector: the claims list), switched in a slim row under the tabs. */
const GROUPS: { id: RightTab; label: string; sub: { id: RightTab; label: string } | null }[] = [
  { id: 'agent', label: 'Agent', sub: { id: 'queue', label: 'Queue' } },
  { id: 'inspector', label: 'Inspector', sub: { id: 'claims', label: 'Claims' } },
];

/** The Plan tab of the dock: shown only while the center shows the Plan tab. */
const PLAN_GROUP = { id: 'plan' as RightTab, label: 'Plan', sub: null };

/** The dock tab that holds `tab`. */
export function dockGroup(tab: RightTab): RightTab {
  return tab === 'queue' ? 'agent' : tab === 'claims' ? 'inspector' : tab;
}

interface Props {
  open: boolean;
  tab: RightTab;
  setTab: (tab: RightTab) => void;
  resize: { width: number; onResize: (w: number) => void; onCommit: () => void; onReset: () => void };
  queueCount: number;
  claimCount: number;
  /** A queue submit that wrote outside the scope, waiting for a decision; null for none. */
  blocked: BlockedTarget | null;
  onAllowOnce: (target: string) => void;
  onWiden: (target: string) => void;
  onDeny: () => void;
  /** The center shows the Plan tab: the dock offers its Plan tab first. */
  planOpen?: boolean;
  /** The open tab's content. */
  children: ReactNode;
}

/** The right dock: its tabs, the out-of-scope banner, and the open tab. */
export function Dock({ open, tab, setTab, resize, queueCount, claimCount, blocked, onAllowOnce, onWiden, onDeny, planOpen = false, children }: Props) {
  const groups = planOpen ? [PLAN_GROUP, ...GROUPS] : GROUPS;
  const group = dockGroup(tab);
  const current = groups.find((g) => g.id === group) ?? GROUPS[0];
  // The queue row shows only while the thread has a queue (or it is open).
  const sub = current.sub;
  const showSub = sub !== null && (group === 'inspector' || queueCount > 0 || tab === 'queue');
  const { mode } = useUiMode();
  return (
    <aside className="dock" hidden={!open}>
      <Resizer side="right" label="Resize the right panel" {...resize} />
      <div className="dock-tabs" role="tablist">
        {groups.map((g) => (
          <button key={g.id} role="tab" aria-selected={group === g.id} className={group === g.id ? 'active' : ''} onClick={() => setTab(g.id)}>
            {g.id === 'inspector' ? word('inspector', mode) : g.label}
          </button>
        ))}
      </div>
      {showSub && sub && (
        <div className="dock-sub">
          <button className={tab === current.id ? 'active' : ''} onClick={() => setTab(current.id)}>
            {current.id === 'agent' ? 'Chat' : 'Details'}
          </button>
          <button className={tab === sub.id ? 'active' : ''} onClick={() => setTab(sub.id)}>
            {sub.id === 'claims' && mode === 'simple' ? 'Rules' : sub.label}
            <span className="dock-sub-count">{sub.id === 'queue' ? queueCount : claimCount}</span>
          </button>
        </div>
      )}

      <div className={`dock-body${tab === 'agent' ? ' agent-body' : tab === 'plan' ? ' plan-body' : ''}`}>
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
