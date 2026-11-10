import { describe, expect, it } from 'vitest';
import type { FindingsTrend, TrendCommit } from '../api/types.js';
import { sparkPath, trendByFolder, trendSummary } from './trend.js';

function commit(sha: string, components: Record<string, number> | null): TrendCommit {
  return {
    sha,
    subject: sha,
    time: 0,
    entry: components && { atMs: 0, dirty: false, index: '', total: 0, components },
  };
}

describe('trendByFolder', () => {
  it('rolls counts up to visible folders and keeps gaps for unchecked commits', () => {
    const trend: FindingsTrend = {
      commits: [
        commit('a', { 'app/x': 2, 'app/x/deep': 1, lib: 1 }),
        commit('b', null),
        commit('c', { lib: 3 }),
      ],
    };
    const out = trendByFolder(trend, ['app/x', 'lib', 'clean']);
    expect(out.get('app/x')).toEqual([3, null, 0]);
    expect(out.get('lib')).toEqual([1, null, 3]);
    expect(out.has('clean')).toBe(false);
  });
});

describe('sparkPath', () => {
  it('breaks the line at a commit with no run', () => {
    expect(sparkPath([0, 2, null, 1], 30, 10)).toBe('M0.0 10.0 L10.0 0.0 M30.0 5.0');
  });

  it('centers a single value and is empty with none', () => {
    expect(sparkPath([1], 40, 10)).toBe('M20.0 0.0');
    expect(sparkPath([null, null], 40, 10)).toBe('');
  });
});

describe('trendSummary', () => {
  it('names first and last known counts', () => {
    expect(trendSummary([null, 4, null, 1])).toBe('4 → 1 finding(s) over 2 checked commit(s)');
    expect(trendSummary([null])).toBe('no checked commits');
  });
});
