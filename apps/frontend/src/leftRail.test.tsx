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
      openFiles={<div className="open-files-stub" />}
      openCount={2}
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
      onFleet={noop}
      onDeleteThread={async () => 'done'}
      hues={new Map()}
    />,
  );

describe('left rail', () => {
  it('has the Attention list that opens Fleet, and a Threads / Files toggle', () => {
    const html = rail('threads');
    expect(html).not.toContain('rail-new');
    expect(html).toContain('class="attention-fleet"');
    const toggle = [...html.matchAll(/<button role="tab" aria-selected="(true|false)"[^>]*>([^<]+)/g)].map((m) => `${m[2].trim()}${m[1] === 'true' ? '*' : ''}`);
    expect(toggle).toEqual(['Threads*', 'Files', 'Open']);
    for (const gone of ['Worktrees', 'Providers', 'Usage', 'Settings', 'Chart']) expect(html).not.toContain(`>${gone}<`);
    expect(html).toContain('Needs your OK');
  });

  it('shows a thread worktree branch on its row', () => {
    const html = rail('threads');
    const metas = [...html.matchAll(/<span class="thread-meta">(.*?)<\/span><\/span>/g)].map((m) => m[1]);
    expect(metas.filter((m) => m.includes('connor/'))).toHaveLength(2);
  });

  it('has a delete button on every thread row', () => {
    expect(rail('threads').match(/aria-label="Delete thread"/g)).toHaveLength(3);
  });
});
