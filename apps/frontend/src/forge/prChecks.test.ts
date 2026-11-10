import { describe, expect, it } from 'vitest';

import type { PrCheck, PrComment } from '../api/types.js';
import { answerPrompt, checkMark, checkState, checksPending } from './prChecks.js';

const check = (status: string, conclusion: string | null, failed = false): PrCheck => ({ id: 1, name: 'test', status, conclusion, url: null, failed });

describe('pull request panel', () => {
  it('marks checks by state', () => {
    expect(checkMark(check('completed', 'failure', true))).toBe('✗');
    expect(checkMark(check('completed', 'success'))).toBe('✓');
    expect(checkMark(check('in_progress', null))).toBe('…');
    expect(checkState(check('completed', 'timed_out', true))).toBe('timed out');
    expect(checkState(check('queued', null))).toBe('queued');
    expect(checksPending([check('completed', 'success'), check('in_progress', null)])).toBe(true);
  });

  it('builds an answer prompt with the comment and its place', () => {
    const c: PrComment = { id: 3, author: 'rev', path: 'b.rs', line: 9, body: 'Rename this.\nPlease.', replies: 0, url: 'u' };
    const text = answerPrompt(41, c);
    expect(text).toContain('@rev on `b.rs:9` on pull request #41');
    expect(text).toContain('> Rename this.\n> Please.');
  });
});
