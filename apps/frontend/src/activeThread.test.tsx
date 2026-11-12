import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { followAttention } from './agent/agentRun.js';
import { ThreadHeader } from './agent/panel/ThreadHeader.js';
import type { AgentThreadHeader, AgentThreadStatus, AgentThreadView } from './api/types.js';
import { Drawer } from './workspace/Drawer.js';

const t = (id: string, status: AgentThreadStatus): AgentThreadHeader => ({ id, status, goal: `goal ${id}`, provider: 'p', model: 'm', created_ms: 1 });
const noop = () => undefined;
const asyncNoop = async () => undefined;

describe('one active thread', () => {
  it('marks the active thread in the Threads drawer', () => {
    const html = renderToStaticMarkup(
      <Drawer
        open
        setOpen={noop}
        tab="threads"
        setTab={noop}
        resize={{ width: 280, onResize: noop, onCommit: noop, onReset: noop }}
        files={null}
        openFiles={null}
        openCount={0}
        threads={[t('a', 'blocked'), t('b', 'idle')]}
        activeThreadId="b"
        queueCounts={{}}
        statusOf={() => ''}
        onPickThread={noop}
        onRefreshThreads={noop}
        injectedFiles={[]}
        compiledPrompt=""
        attention={null}
        nowMs={0}
        onFleet={noop}
        onDeleteThread={async () => 'done'}
      />,
    );
    const rows = [...html.matchAll(/<button class="(thread-item[^"]*)"[^>]*><span class="thread-title">([^<]*)</g)].map((m) => [m[1], m[2]]);
    expect(rows).toEqual([
      ['thread-item', 'goal a'],
      ['thread-item active', 'goal b'],
    ]);
  });

  it('shows the open thread name and state in the Agent header, not a second thread dropdown', () => {
    const view = { id: 'a', goal: 'goal a', scope: '.', provider: 'p', model: 'm', transcript: [] } as unknown as AgentThreadView;
    const html = renderToStaticMarkup(
      <ThreadHeader
        thread={view}
        threads={[t('a', 'blocked'), t('b', 'idle')]}
        threadPicker={0}
        showArchived={false}
        setShowArchived={noop}
        mainId={null}
        labelContext={{ nowMs: 0, scope: '.', mainId: null }}
        busy=""
        models={null}
        threadModel={null}
        removing="idle"
        setRemoving={noop}
        open={asyncNoop}
        setForkDraft={noop}
        setNewDraft={noop}
        refreshModels={asyncNoop}
        run={asyncNoop}
        setThread={noop}
        setNotes={noop}
        refreshList={asyncNoop}
        showError={noop}
        archiveThread={asyncNoop}
        onDelete={noop}
        onInspectPrompt={noop}
      />,
    );
    expect(html).toMatch(/data-testid="agent-thread-name"[^>]*>goal a</);
    expect(html).toMatch(/class="thread-state state-blocked"[^>]*>blocked</);
    // The switcher is a compact button, not a picker that shows the thread again.
    expect(html).toContain('aria-label="Switch agent thread"');
    expect(html).toMatch(/select-value placeholder">Switch</);
  });
});

/** A stand-in for the browser's `EventSource` that counts the streams it opens. */
class FakeSource {
  static OPEN = 1;
  static opened: FakeSource[] = [];
  readyState = 0;
  closed = false;
  handlers = new Map<string, (() => void)[]>();
  constructor(readonly url: string) {
    FakeSource.opened.push(this);
  }
  addEventListener(name: string, fn: () => void) {
    this.handlers.set(name, [...(this.handlers.get(name) ?? []), fn]);
  }
  emit(name: string) {
    if (name === 'open') this.readyState = FakeSource.OPEN;
    for (const fn of this.handlers.get(name) ?? []) fn();
  }
  close() {
    this.closed = true;
  }
}

describe('attention stream', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    FakeSource.opened = [];
  });

  it('shares one stream between the panels and closes it after the last one stops', () => {
    vi.stubGlobal('EventSource', FakeSource);
    const drawer = vi.fn();
    const panel = vi.fn();
    const stopDrawer = followAttention(drawer);
    const source = FakeSource.opened[0]!;
    source.emit('open');
    // A listener that joins an open stream reads its data once at once.
    const stopPanel = followAttention(panel);
    expect(FakeSource.opened).toHaveLength(1);
    expect(panel).toHaveBeenCalledTimes(1);
    source.emit('thread.attention_changed');
    expect(drawer).toHaveBeenCalledTimes(2);
    expect(panel).toHaveBeenCalledTimes(2);
    stopDrawer();
    expect(source.closed).toBe(false);
    stopPanel();
    expect(source.closed).toBe(true);
  });
});
