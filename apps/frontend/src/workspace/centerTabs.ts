import type { AgentCenterKind } from '../agent/agentView.js';

/** A top-bar page shown in the center pane. */
export type CenterPage = 'providers' | 'usage' | 'settings';

export type CenterView = 'chart' | 'plan' | 'diff' | 'editor' | 'review' | 'fleet' | 'agent' | 'machine' | CenterPage;

/** The views that can cover the chart, as App holds them. The matrix is not one: it is a
 *  chart view (the toolbar's View), so the chart's header and toolbar stay. */
export interface CenterState {
  /** A top-bar page (Providers, Usage, Settings); it covers every other view. */
  page?: CenterPage | null;
  fleet: boolean;
  /** The agent panel's view in the center pane (`onCenterChange`). */
  agent: AgentCenterKind | null;
  machine: boolean;
  /** The chart is at a file level: the file editor shows. */
  file: boolean;
}

/** The view the center pane shows (`chart` also when the chart shows the matrix); the
 *  same order as App renders them. */
export function activeCenter(s: CenterState): CenterView {
  if (s.page) return s.page;
  if (s.fleet) return 'fleet';
  if (s.agent) return s.agent;
  if (s.machine) return 'machine';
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

/** The center tab bar: Chart, Plan (the chart with the plan board), Diff, Editor, Review and Fleet, plus the open view when it is none of them (Agent, Machine). A top-bar page
 *  (Providers, Usage, Settings) has its tab in the top bar only; the app hides this row there. */
export function centerTabs(active: CenterView, a: CenterAvail): CenterTab[] {
  const tabs: CenterTab[] = [
    { id: 'chart', label: 'Chart', title: 'The architecture chart (Esc goes back to it)', off: null },
    { id: 'plan', label: 'Plan', title: 'Write a plan: the steps, and the parts of the chart each step changes; then let the agent carry it out', off: null },
    {
      id: 'diff',
      label: 'Diff',
      title: "What the open agent thread changed in its own copy of the repo (worktree): the diff (/diff)",
      off: !a.thread ? 'Open a thread first' : !a.worktree ? 'This thread has no worktree folder' : null,
    },
    { id: 'editor', label: 'Editor', title: a.lastFile ? `Open ${a.lastFile} again` : 'The file editor', off: active === 'editor' || a.lastFile ? null : 'Open a file first' },
    { id: 'review', label: 'Review', title: "A review of the open agent thread's changes; the first click runs /review", off: a.thread ? null : 'Open a thread first' },
    { id: 'fleet', label: 'Fleet', title: 'All agent threads at a glance, and which ones need you (/fleet)', off: null },
  ];
  const extra: Partial<Record<CenterView, CenterTab>> = {
    agent: { id: 'agent', label: 'Agent', title: 'The agent view', off: null },
    machine: { id: 'machine', label: 'Machine', title: 'The state machine diagram', off: null },
  };
  const more = extra[active];
  return more ? [...tabs, more] : tabs;
}
