import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader } from './api/types.js';
import { Drawer, type DrawerTab } from './workspace/Drawer.js';

const noop = () => undefined;
const t = (id: string, worktree?: boolean): AgentThreadHeader => ({
  id,
  goal: `goal ${id}`,
  provider: 'p',
  model: 'm',
  created_ms: 1,
  ...(worktree ? { worktree: { path: `.connor-state/worktrees/${id}`, branch: `connor/${id}`, base: 'abc' } } : {}),
});

const rail = (tab: DrawerTab) =>
  renderToStaticMarkup(
    <Drawer
      open
      setOpen={noop}
      tab={tab}
      setTab={noop}
      resize={{ width: 280, onResize: noop, onCommit: noop, onReset: noop }}
      files={<div className="file-tree-stub" />}
      threads={[t('a', true), t('b'), t('c', true)]}
      activeThreadId="c"
      queueCounts={{}}
      statusOf={() => ''}
      onPickThread={noop}
      onRefreshThreads={noop}
      injectedFiles={[]}
      compiledPrompt=""
      attention={{ threads: [{ id: 'a', status: 'blocked', label: 'goal a', parent: null, last_ms: 0 }], blocked: 1, error: 0, done: 0, working: 0, stalled: 0 }}
      nowMs={0}
      onNewThread={noop}
      onFleet={noop}
      fleetOpen={false}
      onPage={noop}
    />,
  );

describe('left rail', () => {
  it('has New thread, the nav with thread and worktree counts and the pages, and the Attention list', () => {
    const html = rail('threads');
    expect(html).toMatch(/class="primary rail-new"[^>]*title="Start a new agent thread \(⌘N\)"/);
    const nav = [...html.matchAll(/<button class="rail-item[^"]*"[^>]*><span>([^<]+)<\/span>(?:<span class="tab-count">(\d+)<\/span>)?|<button class="rail-item"[^>]*>([^<]+)</g)].map((m) =>
      m[3] ?? (m[2] ? `${m[1]} ${m[2]}` : m[1]),
    );
    expect(nav).toEqual(['Threads 3', 'Fleet 1', 'Chart', 'Worktrees 2', 'Files', 'Providers', 'Usage', 'Settings']);
    expect(html).toContain('aria-label="Attention"');
    expect(html).toContain('Needs your OK');
  });

  it('lists the threads that have their own worktree, with branch and path', () => {
    const html = rail('worktrees');
    const rows = [...html.matchAll(/<button class="(thread-item[^"]*)"[^>]*><span class="thread-title">([^<]*)<\/span><span class="thread-meta">([^<]*)</g)].map((m) => [m[1], m[2], m[3]]);
    expect(rows).toEqual([
      ['thread-item', 'goal a', 'connor/a · .connor-state/worktrees/a'],
      ['thread-item active', 'goal c', 'connor/c · .connor-state/worktrees/c'],
    ]);
  });
});
