import type { PlanPos, PlanProposal } from '../../api/types.js';
import { waitsFor } from './planEdit.js';

/** A step card's width, and the room the automatic layout gives a row and a column. */
export const STEP_W = 300;
export const STEP_GAP = 150;
export const COL_GAP = STEP_W + 60;

/** Each step's row: one below the lowest step it waits for (row 0 = starts at once). */
export function stepLevels(plan: PlanProposal): number[] {
  const levels: number[] = [];
  plan.steps.forEach((step, i) => {
    const deps = waitsFor(step, i + 1);
    levels.push(deps.length ? Math.max(...deps.map((d) => (levels[d - 1] ?? 0) + 1)) : 0);
  });
  return levels;
}

/** Where each step sits: where the user put it, else its row, with the steps of one row
 *  (they run in parallel) side by side and centered. */
export function stepPlaces(plan: PlanProposal): PlanPos[] {
  const levels = stepLevels(plan);
  const rows = new Map<number, number[]>();
  levels.forEach((level, i) => rows.set(level, [...(rows.get(level) ?? []), i]));
  return plan.steps.map((step, i) => {
    if (step.pos) return step.pos;
    const row = rows.get(levels[i]!) ?? [i];
    const col = row.indexOf(i);
    return { x: (col - (row.length - 1) / 2) * COL_GAP, y: levels[i]! * STEP_GAP };
  });
}

/** One line between two step cards: the plan's order (`then`) or an arrow the user drew. */
export interface PlanEdge {
  id: string;
  from: number;
  to: number;
  kind: 'then' | 'back' | 'ahead';
  note: string;
  /** The arrow's place in `plan.links`; `null` for an order line. */
  link: number | null;
}

/** The lines of the plan canvas: each step to the next, then the arrows (loops, jumps). */
export function planEdges(plan: PlanProposal): PlanEdge[] {
  const order: PlanEdge[] = plan.steps.flatMap((step, i) => waitsFor(step, i + 1).map((from): PlanEdge => ({ id: `then-${from}-${i + 1}`, from, to: i + 1, kind: 'then', note: '', link: null })));
  const arrows: PlanEdge[] = (plan.links ?? []).map((l, i) => ({ id: `link-${i}`, from: l.from, to: l.to, kind: l.to < l.from ? 'back' : 'ahead', note: l.note, link: i }));
  return [...order, ...arrows];
}

/** Sets the canvas places of steps (1-based number → place), rounded to whole pixels. */
export function setStepPositions(plan: PlanProposal, places: ReadonlyMap<number, { x: number; y: number }>): PlanProposal {
  return {
    ...plan,
    steps: plan.steps.map((s, i) => {
      const p = places.get(i + 1);
      return p ? { ...s, pos: { x: Math.round(p.x), y: Math.round(p.y) } } : s;
    }),
  };
}

/** Forgets every step's place: the automatic layout again. */
export function clearPositions(plan: PlanProposal): PlanProposal {
  return { ...plan, steps: plan.steps.map(({ pos: _pos, ...s }) => s) };
}

/** A card on the canvas: its top-left corner and size. */
export interface CardBox {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** The sides an arrow leaves and enters by: the sides of the two cards that face each other;
 *  cards in about one column use their right sides, so the arrow curves out beside them. */
export function arrowSides(from: CardBox, to: CardBox): { out: 'l' | 'r'; in: 'l' | 'r' } {
  const dx = to.x + to.w / 2 - (from.x + from.w / 2);
  if (Math.abs(dx) < Math.max(from.w, to.w) * 0.75) return { out: 'r', in: 'r' };
  return dx > 0 ? { out: 'r', in: 'l' } : { out: 'l', in: 'r' };
}
