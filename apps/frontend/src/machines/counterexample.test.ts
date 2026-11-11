import { describe, expect, it } from 'vitest';

import type { CheckDiagnostic, SpecMachine, SpecView } from '../api/types.js';
import { counterexamples, parseTrace, traceMarks } from './counterexample.js';

// The messages of `check::compose::tests` in the backend.
const DEADLOCK =
  'machine `s`: deadlock: no event can happen and not every machine is terminal: (m.a, n.x) -start-> (m.b, n.x) -stop-> (m.b, n.y) -finish-> (m.b, n.done)';
const LONG =
  'machine `s`: `always not q.s60` is broken: (p.s0, q.s0) -q0-> (p.s0, q.s1) -q1-> (p.s0, q.s2) -q2-> (p.s0, q.s3) -q3-> … 53 more states … (p.s0, q.s57) -q57-> (p.s0, q.s58) -q58-> (p.s0, q.s59) -q59-> (p.s0, q.s60)';

const m: Pick<SpecMachine, 'name' | 'transitions'> = {
  name: 'm',
  transitions: [
    { from: 'a', to: 'b', event: 'start', line: 6 },
    { from: 'b', to: 'done', event: 'go', line: 7 },
  ],
};

describe('parseTrace', () => {
  it('reads the composed states and the events between them', () => {
    const parsed = parseTrace(DEADLOCK)!;
    expect(parsed.headline).toBe('machine `s`: deadlock: no event can happen and not every machine is terminal');
    expect(parsed.trace.hidden).toBe(0);
    expect(parsed.trace.states.map((s) => [s.index, s.via, s.at.m, s.at.n])).toEqual([
      [0, null, 'a', 'x'],
      [1, 'start', 'b', 'x'],
      [2, 'stop', 'b', 'y'],
      [3, 'finish', 'b', 'done'],
    ]);
  });

  it('reads machine variables apart from the states', () => {
    const { trace } = parseTrace(
      'machine `s`: `always m.n <= 3` is broken: (m.idle, m.n=0) -tick-> (m.idle, m.n=4, k.x)',
    )!;
    expect(trace.states.map((s) => [s.at, s.vars])).toEqual([
      [{ m: 'idle' }, { 'm.n': 0 }],
      [{ m: 'idle', k: 'x' }, { 'm.n': 4 }],
    ]);
  });

  it('keeps the places of the states after the hidden ones', () => {
    const { trace } = parseTrace(LONG)!;
    expect(trace.hidden).toBe(53);
    expect(trace.states.map((s) => s.index)).toEqual([0, 1, 2, 3, 57, 58, 59, 60]);
    expect(trace.states[4].via).toBeNull();
    expect(trace.states[5].via).toBe('q57');
  });

  it('is null without a trace', () => {
    expect(parseTrace('machine `s`: the search for a deadlock is bounded at 100 states')).toBeNull();
  });
});

describe('traceMarks', () => {
  it('marks the states of one machine and only the steps it takes', () => {
    const marks = traceMarks(parseTrace(DEADLOCK)!.trace, m);
    expect([...marks.states]).toEqual([
      ['a', [0]],
      ['b', [1, 2, 3]],
    ]);
    expect([...marks.edges]).toEqual([['a->b', [1]]]);
    expect(marks.last).toBe('b');
  });
});

describe('counterexamples', () => {
  const specs = [
    { component: 'a', machines: [], compositions: [{ name: 's', line: 9, machines: [{ name: 'm' }, { folder: 'b', name: 'n' }], properties: [] }] },
  ] as unknown as SpecView[];
  const diagnostic = (message: string, target = 's'): CheckDiagnostic => ({
    file: 'a/.connor.md',
    line: 9,
    code: 'C0017',
    message,
    help: null,
    component: 'a',
    target,
  });

  it('finds the traces of the compositions that have the machine', () => {
    const found = counterexamples('a', m, specs, [diagnostic(DEADLOCK), diagnostic(DEADLOCK, 'other'), diagnostic('no trace')]);
    expect(found.map((c) => [c.composition, c.line, c.trace.states.length])).toEqual([['s', 9, 4]]);
    expect(found[0].headline).toBe('deadlock: no event can happen and not every machine is terminal');
    expect(counterexamples('b', { name: 'n' }, specs, [diagnostic(DEADLOCK)])).toHaveLength(1);
    expect(counterexamples('a', { name: 'n' }, specs, [diagnostic(DEADLOCK)])).toHaveLength(0);
  });
});
