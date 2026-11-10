import type { OverlayEdge } from '../chart/claims.js';
import type { RuntimeOverlayEdge } from '../chart/runtimeView.js';
import type { ThreadEdge } from '../threadmap/threadMap.js';
import { chartLegend, type CompareChange, type LegendGroup } from './legend.js';
import type { StepVerdict } from '../chart/chartView.js';

/** What the chart's edge colors mean. Exactly one lens is active. */
export type Lens = 'structure' | 'rules' | 'flow' | 'change' | 'runtime' | 'thread';

/** The lenses in key order (`1`–`6`), with their toolbar label and tooltip. */
export const LENSES: readonly { id: Lens; label: string; hint: string }[] = [
  { id: 'structure', label: 'Structure', hint: 'Plain dependency edges' },
  { id: 'rules', label: 'Rules', hint: '`connor check` on the edges: declared, undeclared, forbidden, cycles; boundaries of the selected card' },
  { id: 'flow', label: 'Flow', hint: 'One flow from a .connor.md, step by step' },
  { id: 'change', label: 'Change', hint: 'Compare with a base revision, findings history, change heat, stale descriptions' },
  { id: 'runtime', label: 'Runtime', hint: 'Calls seen in a runtime trace, and those not declared in `uses`' },
  { id: 'thread', label: 'Thread', hint: 'What one agent thread touched, declared, requested and delegated' },
];

export const LENS_KEY = 'connor.lens';

/** The stored lens, or `rules` (the check overlay was on by default before lenses). */
export function readLens(stored: string | null): Lens {
  return LENSES.find((l) => l.id === stored)?.id ?? 'rules';
}

/** The lens of key `1`–`6`, or null for any other key. */
export function lensForKey(key: string): Lens | null {
  const index = '123456'.indexOf(key);
  return key.length === 1 && index >= 0 ? LENSES[index]!.id : null;
}

/** Every overlay as computed from its data; `null` = no data for it. */
export interface LensInputs<F, C, T> {
  check: OverlayEdge[] | null;
  flow: F | null;
  compare: C | null;
  runtime: readonly RuntimeOverlayEdge[] | null;
  thread: T | null;
}

/** The overlays the active lens draws; the others are `null`. `shade` = change marks on
 *  the cards (heat, findings trend, stale fade). */
export interface LensView<F, C, T> extends LensInputs<F, C, T> {
  shade: boolean;
}

/** Picks what `lens` draws. `structure` draws no overlay: the plain code edges. */
export function lensView<F, C, T>(lens: Lens, inputs: LensInputs<F, C, T>): LensView<F, C, T> {
  return {
    check: lens === 'rules' ? inputs.check : null,
    flow: lens === 'flow' ? inputs.flow : null,
    compare: lens === 'change' ? inputs.compare : null,
    runtime: lens === 'runtime' ? inputs.runtime : null,
    thread: lens === 'thread' ? inputs.thread : null,
    shade: lens === 'change',
  };
}

/** The legend of a lens view: its overlay rows plus the code edges and extras on screen. */
export function lensLegend(
  view: LensView<
    { edges: readonly { verdict: StepVerdict }[] },
    { edges: readonly { change: CompareChange }[] },
    { edges: readonly Pick<ThreadEdge, 'kind'>[] }
  >,
  extras: { code: boolean; proposals: number; upward: number; uncounted?: number },
): LegendGroup[] {
  return chartLegend({
    check: view.check,
    flow: view.flow?.edges ?? null,
    compare: view.compare?.edges ?? null,
    runtime: view.runtime,
    thread: view.thread?.edges ?? null,
    ...extras,
  });
}
