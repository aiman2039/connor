import { describe, expect, it } from 'vitest';

import { bisectRequest, groupFindings, itemAnswer, itemStatus, parseReviewArg, queueAsk, queueAskableItems, severityCounts, severityRank, type ReviewFinding } from './reviewCommands.js';
import type { ItemState, ReviewItem } from '../api/types.js';

const finding = (file: string, severity: ReviewFinding['severity'], line: number | null = null): ReviewFinding => ({
  file,
  line,
  severity,
  title: `${severity} in ${file}`,
  detail: '',
  suggestion: null,
});

describe('review helpers', () => {
  it('ranks severities and treats unknown ones as medium', () => {
    expect(severityRank('high')).toBe(0);
    expect(severityRank('low')).toBe(2);
    expect(severityRank('weird')).toBe(1);
  });

  it('groups findings by file, worst file first, lines in order', () => {
    const groups = groupFindings([finding('b.rs', 'low', 3), finding('a.rs', 'medium', 9), finding('c.rs', 'high', 1), finding('a.rs', 'medium', 2), finding('a.rs', 'high', 5)]);
    expect(groups.map((g) => g.file)).toEqual(['a.rs', 'c.rs', 'b.rs']);
    expect(groups[0]!.findings.map((f) => [f.severity, f.line])).toEqual([
      ['high', 5],
      ['medium', 2],
      ['medium', 9],
    ]);
    expect(groupFindings([])).toEqual([]);
  });

  it('counts severities', () => {
    expect(severityCounts([finding('a', 'high'), finding('b', 'high'), finding('c', 'low')])).toBe('2 high · 1 low');
    expect(severityCounts([])).toBe('');
  });

  it('parses /review arguments', () => {
    expect(parseReviewArg(undefined)).toEqual({ kind: 'run' });
    expect(parseReviewArg(' master ')).toEqual({ kind: 'run', base: 'master' });
    expect(parseReviewArg('send')).toEqual({ kind: 'send' });
  });

  it('maps /bisect to a queue request for the open thread', () => {
    expect(bisectRequest(undefined, 't1', 'a', 'g')).toEqual({ queue: { threadId: 't1', scope: 'a', goal: 'g' } });
    expect(bisectRequest(' add tests ', 't1', 'a', 'g')).toEqual({ queue: { threadId: 't1', scope: 'a', goal: 'g', request: 'add tests' } });
    expect(bisectRequest('submit', 't1', 'a', 'g').note).toContain('Queue tab');
    expect(bisectRequest('reopen 2', 't1', 'a', 'g').note).toContain('Queue tab');
  });

  it('reads the status and answer from the item state', () => {
    const item = (state: ItemState): ReviewItem => ({ id: 'i', title: 't', prompt: 'p', options: [], comments: [], state });
    expect(itemStatus(item({ kind: 'open' }))).toBe('unanswered');
    expect(itemStatus(item({ kind: 'drafted', answer: 'a', revised: false }))).toBe('answered');
    expect(itemStatus(item({ kind: 'drafted', answer: 'a', revised: true }))).toBe('edited');
    expect(itemStatus(item({ kind: 'locked', answer: 'a' }))).toBe('locked');
    expect(itemAnswer(item({ kind: 'open' }))).toBe('');
    expect(itemAnswer(item({ kind: 'locked', answer: 'a' }))).toBe('a');
    expect(queueAskableItems([item({ kind: 'open' }), item({ kind: 'locked', answer: 'a' })])).toBe(false);
    expect(queueAskableItems([item({ kind: 'drafted', answer: 'a', revised: false })])).toBe(true);
  });
});
