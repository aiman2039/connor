import { describe, expect, it } from 'vitest';

import type { PlanProposal } from '../../api/types.js';
import { arrowSides, clearPositions, COL_GAP, planEdges, setStepPositions, STEP_GAP, stepLevels, stepPlaces } from './planGraph.js';

const plan: PlanProposal = {
  title: 't',
  verify: '',
  steps: [
    { text: 'a', files: [], kind: 'edit' },
    { text: 'b', files: [], kind: 'edit', pos: { x: 40, y: 7 } },
    { text: 'c', files: [], kind: 'edit' },
  ],
  links: [{ from: 3, to: 1, note: 'until green' }],
};

describe('plan canvas graph', () => {
  it('puts a step where the user left it, else in one column', () => {
    expect(stepPlaces(plan)).toEqual([{ x: 0, y: 0 }, { x: 40, y: 7 }, { x: 0, y: 2 * STEP_GAP }]);
  });

  it('puts parallel steps side by side, one row below what they wait for', () => {
    const fork: PlanProposal = {
      title: 't',
      verify: '',
      steps: [
        { text: 'base', files: [], kind: 'edit' },
        { text: 'left', files: [], kind: 'edit' },
        { text: 'right', files: [], kind: 'edit', after: [1] },
        { text: 'join', files: [], kind: 'edit', after: [2, 3] },
      ],
    };
    expect(stepLevels(fork)).toEqual([0, 1, 1, 2]);
    expect(stepPlaces(fork)).toEqual([
      { x: 0, y: 0 },
      { x: -COL_GAP / 2, y: STEP_GAP },
      { x: COL_GAP / 2, y: STEP_GAP },
      { x: 0, y: 2 * STEP_GAP },
    ]);
    expect(planEdges(fork).map((e) => `${e.from}>${e.to}`)).toEqual(['1>2', '1>3', '2>4', '3>4']);
  });

  it('draws the order between steps, then the arrows', () => {
    expect(planEdges(plan).map((e) => `${e.from}${e.kind === 'then' ? '>' : e.kind === 'back' ? '<' : '~'}${e.to}`)).toEqual(['1>2', '2>3', '3<1']);
    expect(planEdges(plan)[2]).toMatchObject({ note: 'until green', link: 0 });
  });

  it('saves dragged places rounded, and forgets them all on request', () => {
    const moved = setStepPositions(plan, new Map([[1, { x: 10.4, y: 20.6 }]]));
    expect(moved.steps[0]!.pos).toEqual({ x: 10, y: 21 });
    expect(moved.steps[1]!.pos).toEqual({ x: 40, y: 7 });
    expect(clearPositions(moved).steps.some((s) => 'pos' in s)).toBe(false);
  });

  it('joins an arrow by the sides of the two cards that face each other', () => {
    const card = (x: number, y: number) => ({ x, y, w: 300, h: 80 });
    expect(arrowSides(card(0, 300), card(0, 0))).toEqual({ out: 'r', in: 'r' });
    expect(arrowSides(card(0, 0), card(500, 300))).toEqual({ out: 'r', in: 'l' });
    expect(arrowSides(card(500, 300), card(0, 0))).toEqual({ out: 'l', in: 'r' });
  });
});
