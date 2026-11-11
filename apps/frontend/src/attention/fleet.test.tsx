import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader, AgentThreadStatus } from '../api/types.js';
import { FleetBoard } from './FleetBoard.js';
import { changedLine, fleetCards, offBoardLeads, workingChildren } from './fleet.js';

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
  it('shows every thread that is not idle or archived, by attention, with delegated children under their parent', () => {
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
    // Copy cd and Open in terminal only on a card whose thread has a worktree.
    expect(working).not.toContain('Copy cd');
    const first = html.slice(0, html.lastIndexOf('data-testid="fleet-card"'));
    expect(first).toContain('>Copy cd<');
    expect(first).toContain('>Open in terminal<');
  });
});

describe('fleet stop children (#657)', () => {
  const threads = [
    t('lead', 'working', { orchestrate: true }),
    t('k1', 'working', { parent: 'lead', spawned_by_call: 'c1' }),
    t('k2', 'working', { parent: 'lead', spawned_by_call: 'c2' }),
    t('k3', 'blocked', { parent: 'lead', spawned_by_call: 'c3' }),
    t('d1', 'working', { parent: 'lead', delegated_by_call: 'c4' }),
    t('solo', 'working'),
  ];
  const board = (confirmStop?: string) =>
    renderToStaticMarkup(
      <FleetBoard threads={threads} activeId={null} nowMs={1} onOpen={() => undefined} onClose={() => undefined} onChanged={() => undefined} details={{}} confirmStop={confirmStop} />,
    );

  it('cancels only the working threads the lead spawned', () => {
    expect(workingChildren(threads, 'lead').map((c) => c.id)).toEqual(['k1', 'k2']);
    expect(workingChildren(threads, 'solo')).toEqual([]);
  });

  it('offers Stop children on a lead with working children, and asks to confirm first', () => {
    const html = board();
    expect(html.match(/>Stop children</g)).toHaveLength(1);
    expect(html).not.toContain('The lead runs on');
    const confirm = board('lead');
    expect(confirm).toContain('Stop 2 working threads this lead started? The lead runs on.');
    expect(confirm).toMatch(/role="alertdialog" aria-label="Stop children"/);
    expect(confirm).toContain('>Stop 2</button>');
    expect(confirm).toContain('>Cancel</button>');
    expect(confirm).not.toContain('>Stop children<');
  });

  it('offers Stop lead and children on a working lead, and asks to confirm first (#779)', () => {
    const html = board();
    expect(html.match(/>Stop lead and children</g)).toHaveLength(1);
    const confirm = renderToStaticMarkup(
      <FleetBoard threads={threads} activeId={null} nowMs={1} onOpen={() => undefined} onClose={() => undefined} onChanged={() => undefined} details={{}} confirmStopAll="lead" />,
    );
    expect(confirm).toMatch(/role="alertdialog" aria-label="Stop lead and children"/);
    expect(confirm).toContain('Stop the lead and the 2 working threads this lead started?');
    expect(confirm).toContain('>Stop all</button>');
    expect(confirm).not.toContain('>Stop lead and children<');
    // A lead that does not work has only Stop children.
    const idle = threads.map((x) => (x.id === 'lead' ? { ...x, status: 'done' as const } : x));
    const quiet = renderToStaticMarkup(
      <FleetBoard threads={idle} activeId={null} nowMs={1} onOpen={() => undefined} onClose={() => undefined} onChanged={() => undefined} details={{}} />,
    );
    expect(quiet).not.toContain('>Stop lead and children<');
    expect(quiet.match(/>Stop children</g)).toHaveLength(1);
  });

  it('offers Stop children for a lead that is not on the board', () => {
    const idle = [
      t('lead', 'idle', { orchestrate: true, title: 'Big lead' }),
      t('k1', 'working', { parent: 'lead', spawned_by_call: 'c1' }),
      t('k2', 'working', { parent: 'gone', spawned_by_call: 'c2' }),
      t('k3', 'done', { parent: 'quiet', spawned_by_call: 'c3' }),
    ];
    expect(offBoardLeads(idle, fleetCards(idle))).toEqual([
      { id: 'lead', lead: idle[0], working: 1 },
      { id: 'gone', lead: undefined, working: 1 },
    ]);
    expect(offBoardLeads(threads, fleetCards(threads))).toEqual([]);
    const html = renderToStaticMarkup(
      <FleetBoard threads={idle} activeId={null} nowMs={1} onOpen={() => undefined} onClose={() => undefined} onChanged={() => undefined} details={{}} confirmStop="lead" />,
    );
    expect(html).toContain('Lead Big lead (idle) · 1 working thread');
    expect(html).toContain('Lead gone (not listed) · 1 working thread');
    expect(html.match(/>Stop children</g)).toHaveLength(1);
    expect(html).toContain('Stop 1 working thread this lead started? The lead runs on.');
  });
});

describe('fleet interrupted wait (#657)', () => {
  it('shows a lead whose wait a restart interrupted, with Resume', () => {
    const threads = [t('lead', 'idle', { orchestrate: true, interrupted_wait: true }), t('quiet', 'idle')];
    expect(fleetCards(threads).map((c) => c.thread.id)).toEqual(['lead']);
    const html = renderToStaticMarkup(
      <FleetBoard threads={threads} activeId={null} nowMs={1} onOpen={() => undefined} onClose={() => undefined} onChanged={() => undefined} details={{}} />,
    );
    expect(html).toContain('interrupted wait</span>');
    expect(html).toContain('Resume?');
    expect(html).toContain('>Resume</button>');
    // A live run's saved wait is not interrupted.
    expect(fleetCards([t('lead', 'working', { interrupted_wait: true })])[0].thread.id).toBe('lead');
    expect(renderToStaticMarkup(
      <FleetBoard threads={[t('lead', 'working', { interrupted_wait: true })]} activeId={null} nowMs={1} onOpen={() => undefined} onClose={() => undefined} onChanged={() => undefined} details={{}} />,
    )).not.toContain('>Resume</button>');
  });
});
