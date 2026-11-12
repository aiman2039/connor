import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { agentCenterKind } from '../agent/agentView.js';
import { CenterTabBar } from './CenterTabBar.js';
import { activeCenter, centerTabs, type CenterAvail, type CenterState } from './centerTabs.js';

const none: CenterState = { fleet: false, agent: null, machine: false, file: false };
const avail: CenterAvail = { thread: true, worktree: true, lastFile: 'src/a.ts' };

describe('center tab bar', () => {
  it('names the view that covers the chart, in the order the app draws them', () => {
    expect(activeCenter(none)).toBe('chart');
    expect(activeCenter({ ...none, file: true })).toBe('editor');
    expect(activeCenter({ ...none, file: true, agent: 'diff' })).toBe('diff');
    expect(activeCenter({ ...none, agent: 'review', fleet: true })).toBe('fleet');
    expect(activeCenter({ ...none, machine: true, file: true })).toBe('machine');
  });

  it('lists Chart, Plan, Diff, Editor, Review and Fleet, plus the open view when it is another one', () => {
    expect(centerTabs('diff', avail).map((t) => t.label)).toEqual(['Chart', 'Plan', 'Diff', 'Editor', 'Review', 'Fleet']);
    expect(centerTabs('machine', avail).map((t) => t.label)).toEqual(['Chart', 'Plan', 'Diff', 'Editor', 'Review', 'Fleet', 'Machine']);
  });

  it('shows the same tabs on the chart, and the matrix is a chart view, not a tab', () => {
    expect(centerTabs('chart', avail).map((t) => t.label)).toEqual(['Chart', 'Plan', 'Diff', 'Editor', 'Review', 'Fleet']);
    // A top-bar page has its tab in the top bar only, not a second one here.
    expect(centerTabs('settings', avail).map((t) => t.label)).toEqual(['Chart', 'Plan', 'Diff', 'Editor', 'Review', 'Fleet']);
  });

  it('turns off the tabs that cannot open now and says why', () => {
    const off = (id: string, a = avail, active: Parameters<typeof centerTabs>[0] = 'fleet') => centerTabs(active, a).find((t) => t.id === id)?.off;
    expect(off('diff', { ...avail, thread: false })).toBe('Open a thread first');
    expect(off('diff', { ...avail, worktree: false })).toBe('This thread has no worktree folder');
    expect(off('review', { ...avail, thread: false })).toBe('Open a thread first');
    expect(off('editor', { ...avail, lastFile: null })).toBe('Open a file first');
    expect(off('editor', { ...avail, lastFile: null }, 'editor')).toBeNull();
    expect(off('chart')).toBeNull();
  });

  it('marks the active tab and has no separate back button (Chart goes back)', () => {
    const html = renderToStaticMarkup(<CenterTabBar tabs={centerTabs('diff', avail)} active="diff" onPick={() => undefined} />);
    expect(html).not.toContain('Back to Chart');
    expect(html).toMatch(/>Chart</);
    expect(html).toMatch(/aria-selected="true" class="center-tab on"[^>]*>Diff</);
    expect(html.match(/aria-selected="true"/g)).toHaveLength(1);
  });

  it('tells the app which agent view covers the chart', () => {
    const base = { hasThread: true, center: null, diff: false, connor: null, inspect: false, init: false };
    expect(agentCenterKind(base)).toBeNull();
    expect(agentCenterKind({ ...base, diff: true })).toBe('diff');
    expect(agentCenterKind({ ...base, connor: { kind: 'review' } })).toBe('review');
    expect(agentCenterKind({ ...base, connor: { kind: 'check' } })).toBe('agent');
    expect(agentCenterKind({ ...base, diff: true, center: 'settings' })).toBe('agent');
    expect(agentCenterKind({ ...base, diff: true, hasThread: false })).toBeNull();
  });
});
