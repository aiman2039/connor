import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { api } from '../api/api.js';
import type { AttentionReport } from '../api/types.js';
import { AttentionList } from './AttentionList.js';
import { attentionGroups } from './groups.js';
import { followAttentionReport } from './useAttention.js';

const MIN = 60_000;
const report: AttentionReport = {
  threads: [
    { id: 'a', status: 'blocked', label: 'Update deps', parent: null, last_ms: 0 },
    { id: 'b', status: 'error', label: 'Add payments API', parent: null, last_ms: 0 },
    { id: 'c', status: 'error', label: null, parent: 'b', last_ms: 50 * MIN },
    { id: 'd', status: 'working', label: 'Index docs', parent: null, last_ms: 58 * MIN },
  ],
  blocked: 1,
  error: 2,
  done: 0,
  working: 1,
  stalled: 0,
};

describe('attention list', () => {
  it('groups the needs-you threads by state with the server counts and each age', () => {
    const groups = attentionGroups(report, 60 * MIN);
    expect(groups.map((g) => [g.status, g.title, g.count])).toEqual([
      ['blocked', 'Needs your OK', 1],
      ['error', 'Failed', 2],
      ['working', 'Working', 1],
    ]);
    expect(groups[1]!.items).toEqual([
      { id: 'b', label: 'Add payments API', age: '1h ago', parent: null },
      { id: 'c', label: 'Empty thread', age: '10m ago', parent: 'b' },
    ]);
    expect(attentionGroups(null, 0)).toEqual([]);
  });

  it('shows each group and thread, marks the open one, and says when nothing needs the user', () => {
    const html = renderToStaticMarkup(<AttentionList report={report} nowMs={60 * MIN} activeId="d" onPick={() => undefined} onFleet={() => undefined} />);
    expect([...html.matchAll(/<span>([^<]+)<\/span><span class="tab-count">(\d+)</g)].map((m) => `${m[1]} ${m[2]}`)).toEqual([
      'Needs your OK 1',
      'Failed 2',
      'Working 1',
    ]);
    expect(html).toMatch(/class="attention-item active"[^>]*><span class="attention-label">Index docs<\/span><span class="attention-age">2m ago</);
    const empty = renderToStaticMarkup(<AttentionList report={{ threads: [], blocked: 0, error: 0, done: 0, working: 0, stalled: 0 }} nowMs={0} activeId={undefined} onPick={() => undefined} onFleet={() => undefined} />);
    expect(empty).toContain('Nothing needs you.');
  });
});

/** A stand-in for the browser's `EventSource`. */
class FakeSource {
  static OPEN = 1;
  static opened: FakeSource[] = [];
  readyState = 0;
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
  close() {}
}

describe('attention report', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    FakeSource.opened = [];
  });

  it('reads the report when the stream opens and on each change, not before the stream opens', async () => {
    vi.stubGlobal('EventSource', FakeSource);
    const read = vi.spyOn(api, 'agentAttention').mockResolvedValue(report);
    const onReport = vi.fn();
    const stop = followAttentionReport(onReport);
    // No read before the stream's open event: the open event is the first read.
    expect(read).not.toHaveBeenCalled();
    const source = FakeSource.opened[0]!;
    expect(source.url).toBe('/api/agent/attention/events');
    source.emit('open');
    expect(read).toHaveBeenCalledTimes(1);
    await vi.waitFor(() => expect(onReport).toHaveBeenCalledWith(report));
    source.emit('thread.attention_changed');
    expect(read).toHaveBeenCalledTimes(2);
    stop();
  });
});
