import { OVERLAY_STYLE, type OverlayStatus } from '../chart/claims.js';
import type { StepVerdict } from '../chart/chartView.js';
import { RUNTIME_STYLE, runtimeKind } from '../chart/runtimeView.js';
import { MARK_STYLE, type MarkKey } from './marks.js';
import { PLAN_STYLE, type PlanKind } from '../threadmap/planMap.js';
import { THREAD_EDGE_STYLE, threadKindsDrawn, type ThreadEdge } from '../threadmap/threadMap.js';

/** One line of the legend: a stroke sample and what it means. */
export interface LegendRow {
  key: string;
  label: string;
  color: string;
  dash?: string;
}

/** The rows of one overlay (or the plain code edges) under a short title. */
export interface LegendGroup {
  title: string;
  rows: LegendRow[];
}

interface Style {
  color: string;
  dash?: string;
  label: string;
}

/** Flow steps by verdict; `note` is added to the edge label. */
export const FLOW_STEP_STYLE: Record<StepVerdict, Style & { note?: string }> = {
  proven: { color: 'var(--accent)', label: 'step proven' },
  open: { color: 'var(--danger)', dash: '6 4', note: 'no code', label: 'step with no code (C0011)' },
  violated: { color: 'var(--danger)', dash: '2 3', note: 'not as written', label: 'step not as written' },
  excepted: { color: 'var(--edge-proposal)', dash: '2 2', note: 'excepted', label: 'step excepted' },
  unchecked: { color: 'var(--edge-idle)', dash: '2 4', note: 'unchecked', label: 'step not checked' },
};

export type CompareChange = 'added' | 'removed';
export const COMPARE_STYLE: Record<CompareChange, Style> = {
  added: { color: 'var(--ok)', label: 'added since base' },
  removed: { color: 'var(--danger)', dash: '6 4', label: 'removed since base' },
};

/** Plain code edges: colored by the hovered (else selected) card. */
const STRUCTURE_STYLE: Record<'out' | 'in' | 'other', Style> = {
  out: { color: 'var(--accent)', label: 'depends on' },
  in: { color: 'var(--edge-in)', label: 'used by' },
  other: { color: 'var(--edge-idle)', label: 'other' },
};

const EXTRA_STYLE: Record<'adjacent' | 'uncounted' | 'proposed' | 'upward', Style> = {
  adjacent: { color: 'var(--edge-idle)', label: 'declared and used, one band down (quiet)' },
  uncounted: { color: 'var(--edge-idle)', dash: '5 4', label: 'not counted by check (import name, HTTP path, model edge)' },
  proposed: { color: 'var(--edge-proposal)', dash: '3 4', label: 'proposed by the model' },
  upward: { color: 'var(--danger)', label: 'goes up a layer' },
};

/** The rows of `table` whose key is in `present`, in table order. */
export function legendRows<K extends string>(table: Record<K, Style>, present: Iterable<K>): LegendRow[] {
  const keys = new Set(present);
  return (Object.keys(table) as K[])
    .filter((k) => keys.has(k))
    .map((k) => ({ key: k, label: table[k].label, color: table[k].color, dash: table[k].dash }));
}

/** What is drawn on the chart now; `null` = that overlay is off. */
export interface LegendInputs {
  check: readonly { status: OverlayStatus }[] | null;
  flow: readonly { verdict: StepVerdict }[] | null;
  compare: readonly { change: CompareChange }[] | null;
  runtime: readonly { undeclared: readonly string[] }[] | null;
  thread: readonly Pick<ThreadEdge, 'kind'>[] | null;
  /** The card marks of the plan overlay on screen. */
  plan?: readonly PlanKind[] | null;
  /** Plain dependency edges are drawn. */
  code: boolean;
  proposals: number;
  upward: number;
  /** Drawn code edges that `connor check` does not count (faint, never red). */
  uncounted?: number;
  /** Schematic: proven `uses` one band down, drawn thin and grey. */
  adjacent?: number;
  /** The marks the drawn code edges show (declared, in code, seen at runtime). */
  marks?: Iterable<MarkKey>;
}

/** One group per overlay that draws something, listing only the kinds on screen. */
export function chartLegend(inputs: LegendInputs): LegendGroup[] {
  const groups: LegendGroup[] = [
    { title: 'Check', rows: legendRows(OVERLAY_STYLE, (inputs.check ?? []).map((e) => e.status)) },
    { title: 'Flow', rows: legendRows(FLOW_STEP_STYLE, (inputs.flow ?? []).map((e) => e.verdict)) },
    { title: 'Compare', rows: legendRows(COMPARE_STYLE, (inputs.compare ?? []).map((e) => e.change)) },
    { title: 'Runtime', rows: legendRows(RUNTIME_STYLE, (inputs.runtime ?? []).map(runtimeKind)) },
    { title: 'Thread', rows: legendRows(THREAD_EDGE_STYLE, threadKindsDrawn(inputs.thread ?? [])) },
    { title: 'Plan', rows: legendRows(PLAN_STYLE, inputs.plan ?? []) },
    { title: 'Code', rows: inputs.code ? legendRows(STRUCTURE_STYLE, ['out', 'in', 'other'] as const) : [] },
    { title: 'Marks', rows: legendRows(MARK_STYLE, inputs.marks ?? []) },
    {
      title: 'Other',
      rows: legendRows(EXTRA_STYLE, [
        ...((inputs.adjacent ?? 0) > 0 ? (['adjacent'] as const) : []),
        ...((inputs.uncounted ?? 0) > 0 ? (['uncounted'] as const) : []),
        ...(inputs.proposals > 0 ? (['proposed'] as const) : []),
        ...(inputs.upward > 0 ? (['upward'] as const) : []),
      ]),
    },
  ];
  return groups.filter((g) => g.rows.length > 0);
}
