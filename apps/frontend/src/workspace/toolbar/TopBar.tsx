import { gateOffHelp } from '../../commands/modelCommands.js';
import { Icon } from '../../ui/Icon.js';
import { healthClass, healthText, serverReachable } from '../health.js';
import type { HealthState } from '../useHealth.js';

export type AppTab = 'workspace' | 'providers' | 'usage' | 'settings';

interface Props {
  activeTab: AppTab;
  setActiveTab: (tab: AppTab) => void;
  /** The scope shown in the switch (already in display form). */
  scope: string;
  /** The scope switch: opens the Threads panel. */
  onScope: () => void;
  /** Providers and Usage read the usage again when opened. */
  onRefreshUsage: () => void;
  health: string;
  healthState: HealthState;
  modelAnswered: boolean;
  gateOff: string | null;
  /** Graph data source, e.g. `repo-static+scip · components · 1a2b3c4d`. */
  source: string;
  graphCommit: string;
  /** Scans the repository again (the index badge). */
  onRescan: () => void;
  busy: boolean;
}

/** The top bar: brand and scope switch, page tabs, health and graph badges. */
export function TopBar({ activeTab, setActiveTab, scope, onScope, onRefreshUsage, health, healthState, modelAnswered, gateOff, source, graphCommit, onRescan, busy }: Props) {
  const reachable = serverReachable(healthState);
  return (
    <header className="topbar">
      <div className="brand">
        <span className="logo">◈</span>
        <span>Connor</span>
        <span className="brand-sep" aria-hidden="true">/</span>
        <button className="scope-switch" title="Change scope: open the Threads panel" onClick={onScope}>
          {scope}
          <Icon name="chevronDown" size={11} />
        </button>
      </div>
      <nav className="nav-tabs">
        <button className={activeTab === 'workspace' ? 'active' : ''} onClick={() => setActiveTab('workspace')}>
          Workspace
        </button>
        <button
          className={activeTab === 'providers' ? 'active' : ''}
          onClick={() => {
            setActiveTab('providers');
            onRefreshUsage();
          }}
        >
          Providers
        </button>
        <button
          className={activeTab === 'usage' ? 'active' : ''}
          onClick={() => {
            setActiveTab('usage');
            onRefreshUsage();
          }}
        >
          Usage
        </button>
        <button className={activeTab === 'settings' ? 'active' : ''} onClick={() => setActiveTab('settings')}>
          Settings
        </button>
      </nav>
      <div className="actions">
        <span className={`status-item${healthClass(healthState)}`} title={health || 'Checking health…'}>
          <span className={`health${healthClass(healthState)}`} />
          {healthText(healthState, modelAnswered)}
        </span>
        {gateOff && reachable && (
          <span className="status-item warn" title={gateOffHelp(gateOff)}>
            Gate off: {gateOff}
          </span>
        )}
        {reachable && (
          <button
            className="badge index-badge"
            title={`Graph data: ${source} (repo-static = folder scan, +scip = code index). Click to scan the repository again (also ⌘K rescan).`}
            disabled={busy}
            onClick={onRescan}
          >
            <Icon name="scan" size={11} />
            {source.includes('scip') ? 'Code index ready' : 'Folder scan only'}
          </button>
        )}
        {graphCommit && <span className="badge mono">{graphCommit.slice(0, 8)}</span>}
      </div>
    </header>
  );
}
