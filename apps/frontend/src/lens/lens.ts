import type { OverlayEdge } from '../chart/claims.js';
import type { RuntimeOverlayEdge } from '../chart/runtimeView.js';
import { planKindsDrawn, type PlanMap } from '../threadmap/planMap.js';
import type { ThreadEdge } from '../threadmap/threadMap.js';
import type { MarkKey } from './marks.js';
import { chartLegend, type CompareChange, type LegendGroup } from './legend.js';
import type { StepVerdict } from '../chart/chartView.js';

/** What the chart's edge colors mean. Exactly one lens is active. */
export type Lens = 'schematic' | 'structure' | 'rules' | 'flow' | 'change' | 'runtime' | 'thread' | 'plan';

/** The lenses in key order (`1`–`8`), with their toolbar label and tooltip. */
export const LENSES: readonly { id: Lens; label: string; hint: string }[] = [
  { id: 'schematic', label: 'Schematic', hint: 'The spec as the picture: bands from layers, edges from `uses` claims; only findings are red' },
  { id: 'structure', label: 'Code', hint: 'Plain dependency edges from the code' },
  { id: 'rules', label: 'Rules', hint: '`connor check` on the edges: declared, undeclared, forbidden, cycles; boundaries of the selected card' },
  { id: 'flow', label: 'Flow', hint: 'One flow from a .connor.md, step by step' },
  { id: 'change', label: 'Change', hint: 'Compare with a base revision, findings history, change heat, stale descriptions' },
  { id: 'runtime', label: 'Runtime', hint: 'Calls seen in a runtime trace, and those not declared in `uses`' },
  { id: 'thread', label: 'Thread', hint: 'What one agent thread touched, declared, requested and delegated' },
  { id: 'plan', label: 'Plan', hint: 'The plan of the open agent thread: the cards each step touches' },
];

export const LENS_KEY = 'connor.lens';

/** The stored lens, or `schematic`: the default picture is the spec. */
export function readLens(stored: string | null): Lens {
  return LENSES.find((l) => l.id === stored)?.id ?? 'schematic';
}

/** The lens of key `1`–`8`, or null for any other key. */
export function lensForKey(key: string): Lens | null {
  const index = '12345678'.indexOf(key);
  return key.length === 1 && index >= 0 ? LENSES[index]!.id : null;
}

/** True when `lens` offers the layer view (`By layer`): the Schematic and Code lenses. */
export function layerLens(lens: Lens): boolean {
  return lens === 'schematic' || lens === 'structure';
}

/** True when `lens` draws the claims of a check run, so the chart runs one. */
export function needsCheck(lens: Lens): boolean {
  return lens === 'schematic' || lens === 'rules' || lens === 'flow';
}

/** Every overlay as computed from its data; `null` = no data for it. */
export interface LensInputs<F, C, T> {
  check: OverlayEdge[] | null;
  flow: F | null;
  compare: C | null;
  runtime: readonly RuntimeOverlayEdge[] | null;
  thread: T | null;
  plan: PlanMap | null;
}

/** The overlays the active lens draws; the others are `null`. `shade` = change marks on
 *  the cards (heat, findings trend, stale fade). `schematic` = bands and edges come from
 *  the rules: no code edges are drawn, only the check's claims. */
export interface LensView<F, C, T> extends LensInputs<F, C, T> {
  shade: boolean;
  schematic: boolean;
}

/** Picks what `lens` draws. `structure` draws no overlay: the plain code edges. */
export function lensView<F, C, T>(lens: Lens, inputs: LensInputs<F, C, T>): LensView<F, C, T> {
  return {
    check: lens === 'rules' || lens === 'schematic' ? inputs.check : null,
    flow: lens === 'flow' ? inputs.flow : null,
    compare: lens === 'change' ? inputs.compare : null,
    runtime: lens === 'runtime' ? inputs.runtime : null,
    thread: lens === 'thread' ? inputs.thread : null,
    plan: lens === 'plan' ? inputs.plan : null,
    shade: lens === 'change',
    schematic: lens === 'schematic',
  };
}

/** The legend of a lens view: its overlay rows plus the code edges and extras on screen. */
export function lensLegend(
  view: LensView<
    { edges: readonly { verdict: StepVerdict }[] },
    { edges: readonly { change: CompareChange }[] },
    { edges: readonly Pick<ThreadEdge, 'kind'>[] }
  >,
  extras: { code: boolean; proposals: number; upward: number; uncounted?: number; adjacent?: number; marks?: Iterable<MarkKey> },
): LegendGroup[] {
  return chartLegend({
    check: view.check,
    flow: view.flow?.edges ?? null,
    compare: view.compare?.edges ?? null,
    runtime: view.runtime,
    thread: view.thread?.edges ?? null,
    plan: view.plan ? planKindsDrawn(view.plan) : null,
    ...extras,
  });
}
