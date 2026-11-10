import { describe, expect, it } from 'vitest';
import { threadEdgeLabel, threadLabel, threadMap, threadMark, threadSummary, type ThreadMapData } from './threadMap.js';

const visible = ['apps/backend', 'apps/cli', 'apps/frontend', 'docs'];

const data = (over: Partial<ThreadMapData> = {}): ThreadMapData => ({
  thread: { id: 't1', scope: 'apps/backend/src/check' },
  files: ['apps/backend/src/check/mod.rs', 'apps/backend/src/lib.rs', 'apps/cli/src/main.rs', 'README.md'],
  diff: { addedNodes: [], addedEdges: [['apps/cli', 'apps/backend/src/check']], removedEdges: [['apps/frontend', 'apps/backend']] },
  requests: [
    { from_thread: 't1', component: 'apps/frontend/src/chart', title: 'add a column', status: 'open' },
    { from_thread: 't1', component: 'apps/frontend/src/api', title: 'add a route type', status: 'open' },
    { from_thread: 't1', component: 'docs', title: 'done already', status: 'accepted' },
    { from_thread: 'other', component: 'apps/cli', title: 'not ours', status: 'open' },
  ],
  threads: [
    { id: 'c1', parent: 't1', delegated_by_call: 'call-1', scope: 'apps/backend/src/check/stages', goal: 'inner' },
    { id: 'c2', parent: 't1', delegated_by_call: 'call-2', scope: 'apps/cli', goal: 'cli work', title: 'CLI' },
    { id: 'f1', parent: 't1', scope: 'docs', goal: 'a fork, not a delegation' },
  ],
  ...over,
});

describe('thread overlay', () => {
  it('marks the scope and the touched nodes, and counts files off the level', () => {
    const map = threadMap(data(), visible);
    expect(map.scope).toBe('apps/backend');
    expect([...map.touched]).toEqual([
      ['apps/backend', 2],
      ['apps/cli', 1],
    ]);
    expect(map.hiddenFiles).toBe(1);
    expect(threadMark(map, 'apps/backend')).toBe('both');
    expect(threadMark(map, 'apps/cli')).toBe('touched');
    expect(threadMark(map, 'docs')).toBeUndefined();
    expect(threadMark(threadMap(data({ files: [] }), visible), 'apps/backend')).toBe('scope');
  });

  it('draws changed uses, open requests and delegations between visible nodes', () => {
    const map = threadMap(data(), visible);
    expect(map.edges.map((e) => [e.kind, e.from, e.to, threadEdgeLabel(e)])).toEqual([
      ['removed', 'apps/frontend', 'apps/backend', 'uses removed'],
      ['added', 'apps/cli', 'apps/backend', 'uses added'],
      // Two requests to the same visible node share one arrow.
      ['request', 'apps/backend', 'apps/frontend', 'request: add a column (+1 more)'],
      // The child inside the scope's own node draws no arrow; forks are not delegations.
      ['delegate', 'apps/backend', 'apps/cli', 'delegate: CLI'],
    ]);
    expect(threadSummary(map)).toBe(
      'thread: scope apps/backend · 2 touched · 1 file(s) off this level · 1 added · 1 removed · 1 request(s) · 1 delegated',
    );
  });

  it('says when the worktree diff is unknown', () => {
    const map = threadMap(data({ files: null, diff: null, requests: [], threads: [] }), ['apps/cli']);
    expect(map.noWorktree).toBe(true);
    expect(map.edges).toEqual([]);
    expect(threadSummary(map)).toBe('thread: scope not on this level · no worktree diff');
  });

  it('names a thread by title, goal, preview or id', () => {
    expect(threadLabel({ id: 't', title: 'Fix', goal: 'g', scope: 'a', status: 'working' })).toBe('Fix · a · working');
    expect(threadLabel({ id: 't', goal: '', preview: 'hello', status: 'idle' })).toBe('hello · .');
    expect(threadLabel({ id: 't9', goal: '' })).toBe('t9 · .');
  });
});
