import { visibleOwner } from './chartView.js';
import type { ComponentIntent, RuntimeEdge, RuntimeReport } from '../api/types.js';

/** Example span names kept per drawn edge. */
const MAX_EXAMPLES = 5;

/** One runtime edge between visible nodes. */
export interface RuntimeOverlayEdge {
  from: string;
  to: string;
  /** Observed calls, summed over the rolled-up component pairs. */
  count: number;
  examples: string[];
  /** Component pairs, e.g. `a → b`. */
  pairs: string[];
  /** Pairs seen at runtime that the caller's spec does not declare in `uses`. */
  undeclared: string[];
}

/** True when `from` has a spec and its `uses` does not list `to`. */
export function isUndeclared(edge: Pick<RuntimeEdge, 'from' | 'to'>, intents: readonly ComponentIntent[]): boolean {
  const intent = intents.find((i) => i.component === edge.from);
  return intent !== undefined && !intent.uses.includes(edge.to);
}

/** Runtime edges rolled up to the visible nodes; edges inside one visible node are dropped.
 *  With `intents` (compare mode), each edge lists its undeclared pairs. */
export function runtimeOverlay(
  edges: readonly RuntimeEdge[],
  visible: readonly string[],
  intents: readonly ComponentIntent[] | null,
): RuntimeOverlayEdge[] {
  const rolled = new Map<string, RuntimeOverlayEdge>();
  for (const edge of edges) {
    const from = visibleOwner(edge.from, visible);
    const to = visibleOwner(edge.to, visible);
    if (!from || !to || from === to) continue;
    const key = `${from}→${to}`;
    const out = rolled.get(key) ?? { from, to, count: 0, examples: [], pairs: [], undeclared: [] };
    const pair = `${edge.from} → ${edge.to}`;
    out.count += edge.count;
    out.pairs.push(pair);
    for (const example of edge.examples) {
      if (out.examples.length < MAX_EXAMPLES && !out.examples.includes(example)) out.examples.push(example);
    }
    if (intents && isUndeclared(edge, intents)) out.undeclared.push(pair);
    rolled.set(key, out);
  }
  return [...rolled.values()].sort((a, b) => (a.from + a.to).localeCompare(b.from + b.to));
}

/** Canvas label: the call count, marked when undeclared. */
export function runtimeEdgeLabel(edge: RuntimeOverlayEdge): string {
  return edge.undeclared.length > 0 ? `undeclared ×${edge.count}` : `×${edge.count}`;
}

/** Thick dashed teal; red when undeclared in compare mode. Width grows with the count. */
/** How a runtime edge is drawn and named (edges and the legend). */
export const RUNTIME_STYLE: Record<'seen' | 'undeclared', { color: string; dash: string; label: string }> = {
  seen: { color: 'var(--runtime)', dash: '8 5', label: 'called at runtime' },
  undeclared: { color: 'var(--danger)', dash: '8 5', label: 'runtime call not in uses' },
};

/** The legend key of a runtime edge. */
export function runtimeKind(edge: { undeclared: readonly string[] }): 'seen' | 'undeclared' {
  return edge.undeclared.length > 0 ? 'undeclared' : 'seen';
}

export function runtimeEdgeStyle(edge: RuntimeOverlayEdge): { color: string; width: number; dash: string } {
  const { color, dash } = RUNTIME_STYLE[runtimeKind(edge)];
  const width = Math.min(6, 2.4 + Math.log2(Math.max(1, edge.count)) * 0.6);
  return { color, width: Math.round(width * 10) / 10, dash };
}

/** Tooltip: pairs, examples and what is undeclared. */
export function runtimeEdgeTitle(edge: RuntimeOverlayEdge): string {
  const lines = [`${edge.count} runtime call(s): ${edge.pairs.join(', ')}`];
  if (edge.examples.length) lines.push(`spans: ${edge.examples.join(', ')}`);
  if (edge.undeclared.length) lines.push(`not in uses: ${edge.undeclared.join(', ')}`);
  return lines.join('\n');
}

/** Toast text for an imported trace. */
export function runtimeSummary(report: RuntimeReport, compare: RuntimeOverlayEdge[] | null): string {
  let text = `Runtime: ${report.edges.length} edge(s) from ${report.records} record(s)`;
  if (report.unmapped) text += `, ${report.unmapped} unmapped`;
  if (report.skipped) text += `, ${report.skipped} skipped`;
  if (compare) {
    const undeclared = compare.reduce((n, e) => n + e.undeclared.length, 0);
    text += undeclared ? `; ${undeclared} undeclared at runtime` : '; all declared';
  }
  return text;
}
