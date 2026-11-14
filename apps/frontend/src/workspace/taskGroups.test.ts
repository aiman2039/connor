import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader } from '../api/types.js';
import { groupTasks, taskGroup, taskLine } from './taskGroups.js';

const t = (id: string, over: Partial<AgentThreadHeader> = {}): AgentThreadHeader => ({ id, provider: 'p', model: 'm', created_ms: 1, goal: 'g', ...over }) as AgentThreadHeader;

describe('tasks by what they need', () => {
  it('puts blocked, failed and interrupted tasks under Needs you', () => {
    expect([taskGroup(t('a', { status: 'blocked' })), taskGroup(t('b', { status: 'error' })), taskGroup(t('c', { interrupted_wait: true }))]).toEqual(['needs', 'needs', 'needs']);
    expect([taskGroup(t('d', { status: 'working' })), taskGroup(t('e', { status: 'done' })), taskGroup(t('f'))]).toEqual(['working', 'done', 'other']);
  });

  it('groups in a fixed order, keeps list order, and folds empty drafts', () => {
    const threads = [
      t('w', { status: 'working' }),
      t('n', { status: 'blocked' }),
      t('e1', { goal: '' }),
      t('open', { goal: '' }),
      t('parent', { goal: '' }),
      t('kid', { parent: 'parent' }),
      t('old'),
    ];
    const { groups, drafts } = groupTasks(threads, 'open');
    expect(groups.map((g) => [g.label, g.rows.map((r) => r.id)])).toEqual([
      ['Needs you', ['n']],
      ['Working', ['w']],
      ['Earlier', ['open', 'parent', 'kid', 'old']],
    ]);
    expect(drafts.map((d) => d.id)).toEqual(['e1']);
  });

  it("shows the agent's last reply under a task, else the user's question", () => {
    expect(taskLine({ last_reply: 'Done: 3 files', preview: 'fix it' })).toBe('Done: 3 files');
    expect(taskLine({ preview: 'fix it' })).toBe('fix it');
    expect(taskLine({})).toBeNull();
  });
});
