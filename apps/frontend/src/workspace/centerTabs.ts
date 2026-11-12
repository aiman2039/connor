import type { AgentCenterKind } from '../agent/agentView.js';

/** What the center pane shows. */
/** A top-bar page shown in the center pane. */
export type CenterPage = 'providers' | 'usage' | 'settings';

export type CenterView = 'chart' | 'diff' | 'editor' | 'review' | 'fleet' | 'agent' | 'machine' | 'matrix' | CenterPage;

/** The views that can cover the chart, as App holds them. */
export interface CenterState {
  /** A top-bar page (Providers, Usage, Settings); it covers every other view. */
  page?: CenterPage | null;
  fleet: boolean;
  /** The agent panel's view in the center pane (`onCenterChange`). */
  agent: AgentCenterKind | null;
  machine: boolean;
  matrix: boolean;
  /** The chart is at a file level: the file editor shows. */
  file: boolean;
}

/** The view the center pane shows; the same order as App renders them. */
export function activeCenter(s: CenterState): CenterView {
  if (s.page) return s.page;
  if (s.fleet) return 'fleet';
  if (s.agent) return s.agent;
  if (s.machine) return 'machine';
  if (s.matrix) return 'matrix';
  if (s.file) return 'editor';
  return 'chart';
}

export interface CenterTab {
  id: CenterView;
  label: string;
  title: string;
  /** Why the tab cannot open now, or null. */
  off: string | null;
}

/** What the tabs can open now. */
export interface CenterAvail {
  /** The open thread, or null. */
  thread: boolean;
  /** The open thread has a worktree folder. */
  worktree: boolean;
  /** The last file opened in the editor, or null. */
  lastFile: string | null;
}

/** The center tab bar: Chart, Diff, Editor, Review and Fleet, plus the open view when it is none of them (Agent, Machine, Matrix). */
export function centerTabs(active: CenterView, a: CenterAvail): CenterTab[] {
  const tabs: CenterTab[] = [
    { id: 'chart', label: 'Chart', title: 'Back to the chart (Esc)', off: null },
    {
      id: 'diff',
      label: 'Diff',
      title: "The open thread's worktree diff (/diff)",
      off: !a.thread ? 'Open a thread first' : !a.worktree ? 'This thread has no worktree folder' : null,
    },
    { id: 'editor', label: 'Editor', title: a.lastFile ? `Open ${a.lastFile}` : 'The file editor', off: active === 'editor' || a.lastFile ? null : 'Open a file first' },
    { id: 'review', label: 'Review', title: "The open thread's review; runs /review the first time", off: a.thread ? null : 'Open a thread first' },
    { id: 'fleet', label: 'Fleet', title: 'Every thread that needs you (/fleet)', off: null },
  ];
  const extra: Partial<Record<CenterView, CenterTab>> = {
    agent: { id: 'agent', label: 'Agent', title: 'The agent view', off: null },
    machine: { id: 'machine', label: 'Machine', title: 'The state machine diagram', off: null },
    matrix: { id: 'matrix', label: 'Matrix', title: 'The dependency matrix', off: null },
    providers: { id: 'providers', label: 'Providers', title: 'Providers and models', off: null },
    usage: { id: 'usage', label: 'Usage', title: 'Token use and cost', off: null },
    settings: { id: 'settings', label: 'Settings', title: 'Agent settings and schedules', off: null },
  };
  const more = extra[active];
  return more ? [...tabs, more] : tabs;
}
