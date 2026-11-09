import { describe, expect, it } from 'vitest';

import {
  HISTORY_KEY,
  canRecall,
  loadHistory,
  pushHistory,
  queueAfterRun,
  queuePush,
  recallNewer,
  recallOlder,
  runOutcome,
  saveHistory,
  searchHistory,
  threadHistory,
  type HistoryEntry,
} from './composerInput.js';

function history(...items: [string | null, string][]): HistoryEntry[] {
  return items.reduce<HistoryEntry[]>((list, [thread, text]) => pushHistory(list, thread, text), []);
}

describe('history ring', () => {
  it('keeps threads apart, skips repeats and blanks, and caps', () => {
    const list = history(['t1', 'a'], ['t1', 'a'], ['t2', 'x'], ['t1', 'b'], ['t1', '  ']);
    expect(threadHistory(list, 't1')).toEqual(['b', 'a']);
    expect(threadHistory(list, 't2')).toEqual(['x']);
    expect(threadHistory(list, null)).toEqual(['b', 'x', 'a']);
    let capped: HistoryEntry[] = [];
    for (let i = 0; i < 5; i++) capped = pushHistory(capped, 't', `m${i}`, 3);
    expect(capped.map((e) => e.text)).toEqual(['m2', 'm3', 'm4']);
  });

  it('loads and saves through storage and survives bad data', () => {
    const store = new Map<string, string>();
    const storage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) };
    saveHistory(history(['t', 'one'], [null, 'two']), storage);
    expect(loadHistory(storage)).toEqual([
      { thread: 't', text: 'one' },
      { thread: null, text: 'two' },
    ]);
    store.set(HISTORY_KEY, '{bad');
    expect(loadHistory(storage)).toEqual([]);
    store.set(HISTORY_KEY, JSON.stringify([{ text: 3 }, { thread: 1, text: 'ok' }]));
    expect(loadHistory(storage)).toEqual([{ thread: null, text: 'ok' }]);
    expect(loadHistory(null)).toEqual([]);
  });
});

describe('search ranking', () => {
  it('puts prefix matches first, newest first, each text once', () => {
    const list = history(['t', 'fix the parser'], ['t', 'parser tests'], ['t', '/new parse'], ['t', 'run parser'], ['u', 'fix the parser']);
    expect(searchHistory(list, 'PARSER')).toEqual(['parser tests', 'fix the parser', 'run parser']);
    expect(searchHistory(list, '/n')).toEqual(['/new parse']);
    expect(searchHistory(list, '')).toHaveLength(4);
    expect(searchHistory(list, 'nothing')).toEqual([]);
  });
});

describe('recall', () => {
  const texts = ['newest', 'middle', 'oldest'];

  it('walks older and back to the draft', () => {
    const first = recallOlder(texts, null, 'draft')!;
    expect(first).toEqual({ pos: 0, draft: 'draft', shown: 'newest' });
    const second = recallOlder(texts, first, 'newest')!;
    expect(second.shown).toBe('middle');
    const third = recallOlder(texts, second, 'middle')!;
    expect(recallOlder(texts, third, 'oldest')).toBeNull();
    expect(recallNewer(texts, second, 'middle')).toEqual({ recall: { pos: 0, draft: 'draft', shown: 'newest' }, text: 'newest' });
    expect(recallNewer(texts, first, 'newest')).toEqual({ recall: null, text: 'draft' });
    // An edited entry ends browsing: ↑ starts again from the newest with the edit as the draft.
    expect(recallNewer(texts, second, 'middle!')).toBeNull();
    expect(recallOlder(texts, second, 'middle!')).toEqual({ pos: 0, draft: 'middle!', shown: 'newest' });
  });

  it('only recalls in a one-line input or while browsing', () => {
    expect(canRecall('', null)).toBe(true);
    expect(canRecall('one line', null)).toBe(true);
    expect(canRecall('two\nlines', null)).toBe(false);
    expect(canRecall('two\nlines', { pos: 0, draft: '', shown: 'two\nlines' })).toBe(true);
  });
});

describe('queue', () => {
  it('appends for the same thread and replaces for another', () => {
    const one = queuePush(null, 't', 'first');
    const two = queuePush(one, 't', 'second');
    expect(two).toEqual({ thread: 't', text: 'first\n\nsecond', count: 2 });
    expect(queuePush(two, 'u', 'other')).toEqual({ thread: 'u', text: 'other', count: 1 });
  });

  it('sends after a run, waits on a pause, gives the text back on a failure', () => {
    const q = queuePush(null, 't', 'next');
    expect(queueAfterRun(null, 'ended')).toEqual({ kind: 'wait' });
    expect(queueAfterRun(q, 'paused')).toEqual({ kind: 'wait' });
    expect(queueAfterRun(q, 'ended')).toEqual({ kind: 'send', thread: 't', text: 'next' });
    expect(queueAfterRun(q, 'stopped')).toEqual({ kind: 'restore', text: 'next' });
  });

  it('maps run responses to outcomes', () => {
    expect(runOutcome({ end: 'done', thread: {} })).toBe('ended');
    expect(runOutcome({ end: 'step_limit', thread: {} })).toBe('ended');
    expect(runOutcome({ end: 'paused', thread: { pending: { kind: 'write' } } })).toBe('paused');
    expect(runOutcome({ end: 'blocked', thread: {} })).toBe('stopped');
    expect(runOutcome(null)).toBe('stopped');
  });
});
