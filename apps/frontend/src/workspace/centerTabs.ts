import type { AgentCenterKind } from '../agent/agentView.js';

/** A top-bar page shown in the center pane. */
export type CenterPage = 'providers' | 'usage' | 'settings';

export type CenterView = 'home' | 'chart' | 'plan' | 'diff' | 'editor' | 'review' | 'fleet' | 'agent' | 'machine' | CenterPage;

/** The views that can cover the chart, as App holds them. */
export interface CenterState {
  /** A top-bar page (Providers, Usage, Settings); it covers every other view. */
  page?: CenterPage | null;
  fleet: boolean;
  /** The agent panel's view in the center pane (`onCenterChange`). */
  agent: AgentCenterKind | null;
  machine: boolean;
  /** The chart is at a file level: the file editor shows. */
  file: boolean;
  /** Simple mode's start page; every other view covers it. */
  home?: boolean;
}

/** The view the center pane shows; the
 *  same order as App renders them. */
export function activeCenter(s: CenterState): CenterView {
  if (s.page) return s.page;
  if (s.fleet) return 'fleet';
  if (s.agent) return s.agent;
  if (s.machine) return 'machine';
  if (s.file) return 'editor';
  if (s.home) return 'home';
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
  /** The file the editor shows, or null. */
  file: string | null;
  /** Simple mode: a Home tab first (the start page). */
  home?: boolean;
}

/** The center tab bar: Chart, Plan and Fleet, plus the open view when it is none of them (a file, Agent, Diff, Review, Machine). A top-bar page
 *  (Providers, Usage, Settings) has its tab in the top bar only; the app hides this row there. */
export function centerTabs(active: CenterView, a: CenterAvail): CenterTab[] {
  const tabs: CenterTab[] = [
    { id: 'chart', label: 'Chart', title: 'The architecture chart (Esc goes back to it)', off: null },
    { id: 'plan', label: 'Plan', title: 'Write a plan: the steps, and the parts of the chart each step changes; then let the agent carry it out', off: null },
    { id: 'fleet', label: 'Fleet', title: 'All agent threads at a glance, and which ones need you (/fleet)', off: null },
  ];
  const extra: Partial<Record<CenterView, CenterTab>> = {
    agent: { id: 'agent', label: 'Agent', title: 'The agent view', off: null },
    // A file opens from the Explorer (its Open files list switches between them); the tab names it.
    editor: { id: 'editor', label: a.file ? a.file.slice(a.file.lastIndexOf('/') + 1) : 'Editor', title: a.file ?? 'The file editor', off: null },
    // /diff and /review open these; no standing tab (they are agent prompts).
    diff: { id: 'diff', label: 'Diff', title: "What the open agent thread changed (/diff)", off: null },
    review: { id: 'review', label: 'Review', title: "A review of the open agent thread's changes (/review)", off: null },
    machine: { id: 'machine', label: 'Machine', title: 'The state machine diagram', off: null },
  };
  const more = extra[active];
  const all = more ? [...tabs, more] : tabs;
  return a.home ? [{ id: 'home', label: 'Home', title: 'Start a task: say what you want to change', off: null }, ...all] : all;
}
