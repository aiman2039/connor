import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader, AgentThreadStatus } from '../api/types.js';
import { attentionBody, attentionCount, attentionTitle, newlyNeedingUser } from './threadAttention.js';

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
  });
});
