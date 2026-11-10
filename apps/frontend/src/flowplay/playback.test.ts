import { describe, expect, it } from 'vitest';
import { hopPlace, hopText, moveStep, noWitnessText, playbackSteps, stepEmphasis, stepText } from './playback.js';

const flow = {
  name: 'check',
  line: 3,
  emits: [],
  steps: [
    { from: { folder: 'apps/cli', symbol: 'execute' }, to: { folder: 'apps/backend/src/check', symbol: 'run' }, kind: 'call' as const, line: 4 },
    { from: { folder: 'apps/backend/src/check', symbol: 'run' }, to: { folder: '.', symbol: 'Report' }, kind: 'type_use' as const, line: 5 },
    { from: { folder: 'a', symbol: 'top' }, to: { folder: 'b', symbol: 'hello' }, kind: 'reach' as const, within: 3, line: 6 },
    { from: { folder: 'a', symbol: null }, to: { folder: 'b', symbol: null }, kind: 'call' as const, line: 7 },
  ],
};

const hop = (from: string, to: string, file: string, line: number) => ({
  from: `${from}-id`,
  fromName: from,
  fromFolder: 'a',
  to: `${to}-id`,
  toName: to,
  toFolder: 'b',
  file,
  line,
});

describe('flow playback', () => {
  it('writes steps the way the spec does', () => {
    expect(flow.steps.map(stepText)).toEqual([
      'apps/cli.execute -> apps/backend/src/check.run',
      'apps/backend/src/check.run => .Report',
      'a.top ~> b.hello within 3',
      'a -> b',
    ]);
  });

  it('takes verdict, detail and witness from each step claim', () => {
    const chain = [hop('top', 'mid', 'a/src/lib.rs', 5), hop('mid', 'hello', 'b/src/lib.rs', 9)];
    const claims = [
      { id: 'x|flow|check|0', verdict: { state: 'proven' as const }, witness: [hop('execute', 'run', 'apps/cli/src/main.rs', 12)] },
      { id: 'x|flow|check|2', verdict: { state: 'proven' as const }, witness: chain },
      { id: 'x|flow|check|3', verdict: { state: 'open' as const }, detail: 'no chain of at most 4 calls', witness: chain },
      // Another flow's claim with the same step number does not leak in.
      { id: 'x|flow|other|1', verdict: { state: 'violated' as const } },
    ];
    const steps = playbackSteps({ component: 'x' }, flow, claims);
    expect(steps.map((s) => s.verdict)).toEqual(['proven', 'unchecked', 'proven', 'open']);
    expect(steps[2]!.witness).toEqual(chain);
    // A step that is not proven never shows a witness.
    expect(steps[3]!.witness).toEqual([]);
    expect(noWitnessText(steps[3]!)).toBe('no chain of at most 4 calls');
    expect(noWitnessText(steps[1]!)).toBe('not checked; run the check');
    expect(noWitnessText({ verdict: 'open' })).toContain('C0011');
  });

  it('steps forward and back, clamped to the flow', () => {
    expect(moveStep(null, 4, 1)).toBe(0);
    expect(moveStep(null, 4, -1)).toBe(3);
    expect(moveStep(0, 4, -1)).toBe(0);
    expect(moveStep(2, 4, 1)).toBe(3);
    expect(moveStep(3, 4, 1)).toBe(3);
    expect(moveStep(null, 0, 1)).toBeNull();
  });

  it('marks the picked step, the steps before it and the steps after it', () => {
    expect(stepEmphasis(1, null)).toBe('all');
    expect([0, 1, 2].map((s) => stepEmphasis(s, 1))).toEqual(['done', 'current', 'ahead']);
  });

  it('names a hop and its call site', () => {
    expect(hopText(hop('top', 'mid', 'a/src/lib.rs', 5))).toBe('top → mid');
    expect(hopText({ ...hop('x', 'mid', 'a/src/lib.rs', 5), fromName: null })).toBe('a/src/lib.rs → mid');
    expect(hopPlace({ file: 'apps/backend/src/check/mod.rs', line: 40 })).toBe('…/check/mod.rs:40');
    expect(hopPlace({ file: 'src/lib.rs', line: 2 })).toBe('src/lib.rs:2');
  });
});
