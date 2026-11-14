import type { OverlayEdge } from '../chart/claims.js';
import type { RuntimeOverlayEdge } from '../chart/runtimeView.js';
import { planKindsDrawn, type PlanMap } from '../threadmap/planMap.js';
import type { ThreadEdge } from '../threadmap/threadMap.js';
import type { MarkKey } from './marks.js';
import { chartLegend, type CompareChange, type LegendGroup } from './legend.js';
import type { StepVerdict } from '../chart/chartView.js';

/** What the chart's edge colors mean. Exactly one lens is active. */
export type Lens = 'schematic' | 'structure' | 'rules' | 'flow' | 'change' | 'runtime' | 'thread' | 'plan';

/** The lenses in key order (`1`–`8`): the toolbar label (plain words), a short line for the
 *  dropdown, and the tooltip, which starts with the precise term the docs use (Schematic,
 *  Code, Rules, Flow, Change, Runtime, Thread, Plan). */
/** `simple`: the name and line Simple mode shows; a lens without one is Expert only. */
export const LENSES: readonly { id: Lens; label: string; short: string; hint: string; simple?: { label: string; short: string } }[] = [
  { id: 'schematic', label: 'Design', short: "the spec's design", hint: 'Schematic: the design as the spec states it: parts in layers, and the links the rules allow. Only problems show in red.', simple: { label: 'Overview', short: 'the parts and how they fit' } },
  { id: 'structure', label: 'Code links', short: 'dependencies in code', hint: 'Code: the links found in the code, with no rules on top.', simple: { label: 'Connections', short: 'what uses what' } },
  { id: 'rules', label: 'Rule check', short: 'connor check per link', hint: 'Rules: checks each link against the rules (`connor check`): allowed, not declared, forbidden, loops. Select a card to see its boundaries.' },
  { id: 'flow', label: 'Flows', short: 'one flow, step by step', hint: 'Flow: walks one flow from a .connor.md, step by step.' },
  { id: 'change', label: 'Changes', short: 'compare with a version', hint: 'Change: compares with an earlier version: what changed, the history of findings, where changes happen most, and descriptions that are out of date.', simple: { label: 'Recent changes', short: 'what changed lately' } },
  { id: 'runtime', label: 'Live calls', short: 'seen at runtime', hint: 'Runtime: calls seen while the program ran (a runtime trace), and the calls that the spec does not declare in `uses`.' },
  { id: 'thread', label: 'Agent work', short: "one thread's work", hint: 'Thread: what one agent thread read, changed, declared, asked for and handed to other threads.', simple: { label: 'Agent work', short: 'what a task read and changed' } },
  { id: 'plan', label: 'Plan', short: "the thread's plan", hint: "Plan: the plan of the open agent thread (the agent's or yours): the parts each step touches." },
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
