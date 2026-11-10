import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader, AgentThreadStatus } from '../api/types.js';
import { FleetBoard } from './FleetBoard.js';
import { changedLine, fleetCards } from './fleet.js';

const t = (id: string, status: AgentThreadStatus, more: Partial<AgentThreadHeader> = {}): AgentThreadHeader => ({
  id,
  status,
  goal: `goal ${id}`,
  provider: 'openai',
  model: 'gpt-5',
  created_ms: 1,
  last_ms: 1,
  scope: '.',
  ...more,
});
const wt = (id: string) => ({ worktree: { path: `.connor-state/worktrees/${id}`, branch: `connor/${id}`, base: 'abc' } });

describe('fleet board', () => {
  it('shows every thread that is not idle or archived, by attention, with delegated and spawned children under their parent', () => {
    const cards = fleetCards([
      t('idle', 'idle'),
      t('w', 'working', { last_ms: 9 }),
      t('p', 'blocked'),
      t('child', 'blocked', { parent: 'p', delegated_by_call: 'call1' }),
      t('fork', 'done', { parent: 'p' }),
      t('kid', 'working', { parent: 'p', spawned_by_call: 'call2' }),
      t('gone', 'error', { archived: true }),
      t('orphan', 'error', { parent: 'missing', delegated_by_call: 'c' }),
    ]);
    expect(cards.map((c) => [c.thread.id, c.children.map((x) => x.id)])).toEqual([
      ['p', ['child', 'kid']],
      ['orphan', []],
      ['fork', []],
      ['w', []],
    ]);
  });

  it('says how many files a worktree thread changed', () => {
    expect(changedLine({}, 3)).toBe('no worktree');
    expect(changedLine(wt('a'), undefined)).toBe('changes: …');
    expect(changedLine(wt('a'), 0)).toBe('no changes');
    expect(changedLine(wt('a'), 1)).toBe('1 file changed');
    expect(changedLine(wt('a'), 4)).toBe('4 files changed');
  });

  it('gives each card its goal, scope, model, state, pending request, changes and the actions', () => {
    const html = renderToStaticMarkup(
      <FleetBoard
        threads={[t('a', 'blocked', { title: 'Update deps', ...wt('a') }), t('b', 'working', { stalled_secs: 400 }), t('c', 'idle')]}
        activeId="a"
        nowMs={1}
        onOpen={() => undefined}
        onClose={() => undefined}
        onChanged={() => undefined}
        details={{
          a: { pending: { kind: 'command', argv: ['touch', 'notes.txt'] }, diff: { branch: 'connor/a', base: 'abc', files: ['x.rs', 'y.rs'], diff: '', truncated: false, uncommitted: 0 } },
          b: { pending: null, diff: null },
        }}
      />,
    );
    expect(html.match(/data-testid="fleet-card"/g)).toHaveLength(2);
    expect(html).toContain('Update deps');
    expect(html).toContain('. · openai gpt-5 · 2 files changed');
    expect(html).toContain('Run `touch notes.txt` (not on the verify allowlist)');
    expect(html).toMatch(/Approve once<\/button><button class="danger sm"[^>]*>Deny/);
    expect(html).toContain('>stalled 6m<');
    // A working thread has no decision to make: Diff and Open only.
    const working = html.slice(html.lastIndexOf('data-testid="fleet-card"'));
    expect(working).not.toContain('Approve once');
    expect(working).toContain('>Open<');
  });
});
