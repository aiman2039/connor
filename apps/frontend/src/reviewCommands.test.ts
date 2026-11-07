import { describe, expect, it } from 'vitest';

import { bisectRequest, groupFindings, parseReviewArg, queueAsk, severityCounts, severityRank, type ReviewFinding } from './reviewCommands.js';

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

  it('maps /bisect to a queue request', () => {
    expect(bisectRequest(undefined, 'a', 'g')).toEqual({ queue: { scope: 'a', goal: 'g' } });
    expect(bisectRequest(' add tests ', 'a', 'g')).toEqual({ queue: { scope: 'a', goal: 'g', request: 'add tests' } });
    expect(bisectRequest('submit', 'a', 'g').note).toContain('Queue tab');
    expect(queueAsk({ scope: 'a', goal: 'g' }, 0, 'a')).toBe('g');
    expect(queueAsk({ scope: 'a', goal: ' ' }, 0, 'a')).toBe('Review the next steps in a');
    expect(queueAsk({ scope: 'a', goal: 'g' }, 2, 'a')).toBeNull();
    expect(queueAsk({ scope: 'a', goal: 'g', request: 'r' }, 2, 'a')).toBe('r');
  });
});
