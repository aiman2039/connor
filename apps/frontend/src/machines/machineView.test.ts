import { describe, expect, it } from 'vitest';

import type { CheckClaim, CheckDiagnostic, SpecMachine } from '../api/types.js';
import { isPhaseEvent, livePhase, publishPhase, publishThread } from './livePhase.js';
import { endpointKey, liveMarks, machineModel, machineSummary, machineViewKey, transitionClaimId } from './machineView.js';

const machine: SpecMachine = {
  name: 'run',
  line: 5,
  states_enum: { folder: 'a', symbol: 'Phase' },
  table: { folder: 'a', symbol: 'TABLE' },
  initial: 'idle',
  terminal: ['ended'],
  transitions: [
    { from: 'idle', to: 'busy', event: 'send', line: 10 },
    { from: 'idle', to: 'busy', event: 'command', line: 11 },
    { from: 'busy', to: 'busy', event: 'retry', line: 12 },
    { from: 'busy', to: 'ended', event: 'done', line: 13 },
  ],
  invariants: [
    { from: 'busy', to: 'idle', via: null, line: 14 },
    { from: 'idle', to: 'ended', via: 'busy', line: 15 },
  ],
};

function claim(t: SpecMachine['transitions'][number], verdict: CheckClaim['verdict'], detail?: string): CheckClaim {
  return {
    id: transitionClaimId('a', 'run', t),
    component: 'a',
    kind: 'transition',
    file: 'a/.connor.md',
    line: t.line,
    from: 'a',
    to: 'a',
    label: `run: ${t.from} -> ${t.to} on ${t.event}`,
    group: 'run',
    verdict,
    ...(detail ? { detail } : {}),
  };
}

const [send, command, retry, done] = machine.transitions as [
  SpecMachine['transitions'][number],
  SpecMachine['transitions'][number],
  SpecMachine['transitions'][number],
  SpecMachine['transitions'][number],
];
const claims = [
  claim(send, { state: 'proven' }),
  // A line removed from the code table: C0016 on the spec line.
  claim(command, { state: 'violated' }, 'machine `run`: transition not in the code table'),
  claim(retry, { state: 'proven' }),
  claim(done, { state: 'proven' }),
];
const finding = (line: number | null, code: string, message: string): CheckDiagnostic =>
  ({ file: 'a/.connor.md', line, code, message, help: null, component: 'a', target: 'run' }) as CheckDiagnostic;

describe('machineModel', () => {
  it('lists states in order with initial and terminal flags', () => {
    const model = machineModel('a', machine, claims, []);
    expect(model.states).toEqual([
      { id: 'idle', initial: true, terminal: false },
      { id: 'busy', initial: false, terminal: false },
      { id: 'ended', initial: false, terminal: true },
    ]);
    expect(model.endpoint).toBe('a.Phase');
  });

  it('merges parallel transitions into one edge; the worst verdict colors it', () => {
    const model = machineModel('a', machine, claims, []);
    expect(model.edges.map((e) => [e.id, e.events.map((ev) => ev.event), e.verdict])).toEqual([
      ['busy->busy', ['retry'], 'proven'],
      ['busy->ended', ['done'], 'proven'],
      ['idle->busy', ['send', 'command'], 'violated'],
    ]);
    const broken = model.edges.find((e) => e.id === 'idle->busy')!.events[1]!;
    expect(broken).toEqual({ event: 'command', line: 11, verdict: 'violated', detail: 'machine `run`: transition not in the code table' });
    expect(machineSummary(model)).toBe('3 proven · 1 violated');
  });

  it('a transition with no claim is unchecked', () => {
    const model = machineModel('a', machine, [], []);
    expect(model.edges.every((e) => e.verdict === 'unchecked')).toBe(true);
  });

  it('gives each invariant its C0017 result and keeps other machine findings apart', () => {
    const diagnostics = [
      finding(15, 'C0017', 'machine `run`: a path from `idle` to `ended` skips `busy`'),
      finding(5, 'C0016', 'machine `run`: code transition `busy -> idle on x` is not in the spec'),
      finding(11, 'C0016', 'on a transition line: shown on the edge'),
    ];
    const model = machineModel('a', machine, claims, diagnostics);
    expect(model.invariants).toEqual([
      { text: 'never busy -> idle', line: 14, finding: null, allowed: false },
      { text: 'idle -> ended via busy', line: 15, finding: 'machine `run`: a path from `idle` to `ended` skips `busy`', allowed: false },
    ]);
    expect(model.findings).toEqual([{ line: 5, code: 'C0016', message: 'machine `run`: code transition `busy -> idle on x` is not in the spec' }]);
  });
});

describe('live phase', () => {
  const model = machineModel('a', machine, claims, []);
  const view = { machine: 'a.Phase', phase: 'busy' as const, last: { from: 'idle' as const, event: 'send' as const, to: 'busy' as const } };

  it('highlights the state and the last edge only for the machine the phase names', () => {
    // RunPhase names are the backend's; the test machine uses its own state names.
    expect(liveMarks(model, view as never)).toEqual({ state: 'busy', edge: 'idle->busy' });
    expect(liveMarks(model, { ...view, machine: 'b.Other' } as never)).toEqual({ state: null, edge: null });
    expect(liveMarks(model, null)).toEqual({ state: null, edge: null });
  });

  it('keeps the phase of the open thread only', () => {
    publishThread('t1');
    publishPhase('t2', view as never);
    expect(livePhase()).toEqual({ threadId: 't1', view: null });
    publishPhase('t1', view as never);
    expect(livePhase().view).toBe(view);
    publishThread('t2');
    expect(livePhase()).toEqual({ threadId: 't2', view: null });
  });

  it('reads a phase event of the run stream', () => {
    expect(isPhaseEvent({ type: 'phase', ...view })).toBe(true);
    expect(isPhaseEvent({ type: 'notice', text: 'x' })).toBe(false);
  });

  it('writes an endpoint as the spec does', () => {
    expect(endpointKey({ folder: 'apps/backend/src/agent', symbol: 'RunPhase' })).toBe('apps/backend/src/agent.RunPhase');
    expect(endpointKey({ folder: '.', symbol: 'P' })).toBe('.P');
  });
});

describe('machine view key', () => {
  it('gives another machine a new diagram, and the same machine the same one', () => {
    const key = (component: string, name: string) => machineViewKey({ component, machine: { name } });
    expect(key('a', 'run')).toBe(key('a', 'run'));
    expect(key('a', 'run')).not.toBe(key('a', 'other'));
    expect(key('a', 'run')).not.toBe(key('b', 'run'));
    // A dotted folder and name do not run together.
    expect(key('a.b', 'c')).not.toBe(key('a', 'b.c'));
  });
});
