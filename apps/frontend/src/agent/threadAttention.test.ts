import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader, AgentThreadStatus } from '../api/types.js';
import { attentionBody, attentionCount, attentionTitle, newlyNeedingUser, toNotify } from './threadAttention.js';

const t = (id: string, status: AgentThreadStatus): AgentThreadHeader => ({ id, status, goal: `goal ${id}`, provider: 'p', model: 'm', created_ms: 1 });

describe('thread attention', () => {
  it('counts blocked and unseen finished threads', () => {
    expect(attentionCount([t('a', 'blocked'), t('b', 'done'), t('c', 'idle'), t('d', 'working'), t('e', 'error')])).toBe(3);
  });

  it('finds threads that newly need the user, but not on the first list', () => {
    expect(newlyNeedingUser([], [t('a', 'done')])).toEqual([]);
    const prev = [t('a', 'working'), t('b', 'done')];
    const next = [t('a', 'blocked'), t('b', 'done'), t('c', 'done')];
    expect(newlyNeedingUser(prev, next).map((x) => x.id)).toEqual(['a', 'c']);
  });

  it('puts the count in the title only while hidden', () => {
    expect(attentionTitle('Connor', 2, true)).toBe('(2) Connor');
    expect(attentionTitle('Connor', 2, false)).toBe('Connor');
    expect(attentionTitle('Connor', 0, true)).toBe('Connor');
  });

  it('says what a notification is about', () => {
    expect(attentionBody(t('a', 'blocked'))).toBe('goal a needs your approval');
    expect(attentionBody(t('a', 'done'))).toBe('goal a finished');
    expect(attentionBody(t('a', 'error'))).toBe('goal a failed');
    expect(attentionBody({ ...t('a', 'error'), rate_limit: { at_ms: 1, message: '' } })).toBe('goal a hit a rate limit');
  });

  it('notifies for background threads, the open one only while the tab is hidden', () => {
    const all = { blocked: true, done: true, os: false };
    const fresh = [t('open', 'done'), t('bg', 'blocked')];
    expect(toNotify(fresh, { openId: 'open', hidden: false, settings: all }).map((x) => x.id)).toEqual(['bg']);
    expect(toNotify(fresh, { openId: 'open', hidden: true, settings: all }).map((x) => x.id)).toEqual(['open', 'bg']);
  });

  it('leaves out a kind that is off, and everything before the settings load', () => {
    const fresh = [t('a', 'done'), t('b', 'blocked'), t('c', 'error')];
    expect(toNotify(fresh, { openId: null, hidden: false, settings: { blocked: true, done: false, os: false } }).map((x) => x.id)).toEqual(['b']);
    expect(toNotify(fresh, { openId: null, hidden: false, settings: { blocked: false, done: true, os: false } }).map((x) => x.id)).toEqual(['a', 'c']);
    expect(toNotify(fresh, { openId: null, hidden: false, settings: null })).toEqual([]);
  });
});
