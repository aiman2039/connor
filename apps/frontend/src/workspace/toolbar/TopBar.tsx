import { ChartColumn, Check, LayoutGrid, Plug, Settings, ShieldOff } from 'lucide-react';

import { gateOffHelp } from '../../commands/modelCommands.js';
import { Icon } from '../../ui/Icon.js';
import { useUiMode } from '../../ui/uiMode.js';
import { word } from '../../ui/words.js';
import { healthClass, healthText, serverReachable } from '../health.js';
import { readyCli, setupSteps } from '../setupSteps.js';
import { SetupChecklist } from './SetupChecklist.js';
import type { AgentModels } from '../../api/types.js';
import type { HealthState } from '../useHealth.js';

export type AppTab = 'workspace' | 'providers' | 'usage' | 'settings';

interface Props {
  activeTab: AppTab;
  setActiveTab: (tab: AppTab) => void;
  /** `repo / branch` from the health reply (`repoLabel`); '' before it answers. */
  repo: string;
  /** The open thread's scope (display form), or null at the repo root. */
  scope: string | null;
  /** The repo button: opens the Threads panel. */
  onScope: () => void;
  /** The search field: opens the ⌘K command palette. */
  onSearch: () => void;
  /** Threads that wait for the user (the bell); the bell opens the Threads panel. */
  attention: number;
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
  /** Simple mode's setup checklist: open the page to connect an AI; trust the repo. */
  onConnect?: () => void;
  onTrust?: () => Promise<void>;
  /** The agent models: a CLI default provider counts as a connected AI. */
  models?: AgentModels | null;
}

/** The top bar (#666): serif brand, `repo / branch`, page tabs, the search field (⌘K),
 *  health, gate and index badges, the attention bell and Settings. */
export function TopBar({ activeTab, setActiveTab, repo, scope, onScope, onSearch, attention, onRefreshUsage, health, healthState, modelAnswered, gateOff, source, graphCommit, onRescan, busy, onConnect = () => undefined, onTrust = async () => undefined, models }: Props) {
  const reachable = serverReachable(healthState);
  const { mode } = useUiMode();
  const simple = mode === 'simple';
  const steps = setupSteps({ healthState, gateOff, source, models });
  // No API model, but new tasks start on a signed-in CLI: that is not a warning.
  const cli = healthState === 'no-model' ? readyCli(models) : null;
  const shownState: HealthState = cli ? 'ok' : healthState;
  // Simple mode: while setup is not done, one checklist says what is missing.
  const setup = simple && steps.some((st) => !st.done);
  return (
    <header className="topbar">
      <div className="topbar-left">
      <div className="brand">
        <span className="logo" title="Connor">◈</span>
        <span className="brand-name">Connor</span>
        <span className="brand-sep" aria-hidden="true">/</span>
        <button className="scope-switch" title={`${repo || 'Repository'}${scope ? ` · thread scope ${scope}` : ''}: open the Threads panel`} onClick={onScope}>
          <span className="repo-label">{repo || 'repo'}</span>
          {scope && <span className="scope-label">· {scope}</span>}
          <Icon name="chevronDown" size={11} />
        </button>
      </div>
      <nav className="nav-tabs">
        <button className={activeTab === 'workspace' ? 'active' : ''} onClick={() => setActiveTab('workspace')}>
          <LayoutGrid size={14} aria-hidden="true" />
          Workspace
        </button>
        <button
          className={activeTab === 'providers' ? 'active' : ''}
          onClick={() => {
            setActiveTab('providers');
            onRefreshUsage();
          }}
        >
          <Plug size={14} aria-hidden="true" />
          Providers
        </button>
        <button
          className={activeTab === 'usage' ? 'active' : ''}
          onClick={() => {
            setActiveTab('usage');
            onRefreshUsage();
          }}
        >
          <ChartColumn size={14} aria-hidden="true" />
          Usage
        </button>
        <button className={activeTab === 'settings' ? 'active' : ''} onClick={() => setActiveTab('settings')}>
          <Settings size={14} aria-hidden="true" />
          Settings
        </button>
      </nav>
      </div>
      <button className="topbar-search" title="Search commands (⌘K)" onClick={onSearch}>
        <Icon name="search" size={13} />
        <span className="topbar-search-text">Search or run a command…</span>
        <kbd>⌘K</kbd>
      </button>
      <div className="actions">
        {setup && <SetupChecklist steps={steps} onConnect={onConnect} trust={onTrust} />}
        {!setup && (
          <span
            className={`status-item${healthClass(shownState)}`}
            title={cli ? `New tasks run on ${cli}. One-shot asks (explain, describe) need an API key.` : health || 'Checking health…'}
          >
            <span className={`health${healthClass(shownState)}`} />
            {cli ? cli : simple && healthState === 'no-model' ? word('noModel', mode) : healthText(healthState, modelAnswered)}
          </span>
        )}
        {gateOff && reachable && !setup && (
          <span className="status-item bad" title={gateOffHelp(gateOff)}>
            <ShieldOff size={12} aria-hidden="true" />
            {simple ? word('gateOff', mode) : `Gate off: ${gateOff}`}
          </span>
        )}
        {reachable && (
          <button
            className={`badge index-badge${source.includes('scip') ? ' ready' : ''}`}
            title={`Graph data: ${source} (repo-static = folder scan, +scip = code index). Click to scan the repository again (also ⌘K rescan).`}
            disabled={busy}
            onClick={onRescan}
          >
            {source.includes('scip') ? <Check size={12} aria-hidden="true" /> : <Icon name="scan" size={11} />}
            {source.includes('scip') ? 'Code index ready' : 'Folder scan only'}
          </button>
        )}
        {graphCommit && !simple && <span className="badge mono">{graphCommit.slice(0, 8)}</span>}
        <button
          className="icon ghost topbar-icon"
          title={attention ? `${attention} thread${attention === 1 ? '' : 's'} need you: open the Threads panel` : 'No thread needs you'}
          aria-label={`Notifications${attention ? `: ${attention}` : ''}`}
          onClick={onScope}
        >
          <Icon name="bell" />
          {attention > 0 && <span className="topbar-count">{attention}</span>}
        </button>
      </div>
    </header>
  );
}
