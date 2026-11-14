import { describe, expect, it } from 'vitest';

import { storedMode } from './uiMode.js';
import { glossary, word } from './words.js';

describe('Simple and Expert words', () => {
  it('says plain words in Simple and keeps the precise terms in Expert', () => {
    expect([word('thread', 'simple'), word('thread', 'expert')]).toEqual(['Task', 'Thread']);
    expect([word('fleet', 'simple'), word('chart', 'simple'), word('needsOk', 'simple')]).toEqual(['All tasks', 'Map', 'Needs your review']);
    expect(word('planOnly', 'expert')).toBe('Plan only');
  });

  it('lists only the terms that differ, for the Settings glossary', () => {
    const g = glossary();
    expect(g.some((w) => w.key === 'plan')).toBe(false);
    expect(g.find((w) => w.key === 'worktree')).toEqual({ key: 'worktree', expert: 'Worktree', simple: 'Safe copy' });
  });

  it('starts a new user in Simple and remembers Expert', () => {
    expect([storedMode(null), storedMode('simple'), storedMode('expert'), storedMode('junk')]).toEqual(['simple', 'simple', 'expert', 'simple']);
  });
});
