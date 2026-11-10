import { MarkerType, type Edge } from '@xyflow/react';
import type { OverlayEdge } from '../chart/claims.js';
import { edgeKey, type DiffEdge, type FlowStepEdge, type Proposal } from '../chart/chartView.js';
import { bundleLabel, type BundledEdge } from '../chart/density.js';
import { runtimeEdgeLabel, runtimeEdgeStyle, runtimeEdgeTitle, type RuntimeOverlayEdge } from '../chart/runtimeView.js';
import { UNCOUNTED_CLASS, UNCOUNTED_DASH, canShowViolation, isUncounted, uncountedOpacity } from '../counted/counted.js';
import { stepEmphasis } from '../flowplay/playback.js';
import { MARK_STYLE, RUNTIME_ONLY_STYLE, markKeys, unionMarks, type MarkKey } from '../lens/marks.js';
import { COMPARE_STYLE, FLOW_STEP_STYLE } from '../lens/legend.js';
import { overlayLook } from '../schematic/schematic.js';
import { THREAD_EDGE_STYLE, threadEdgeLabel, type ThreadEdge } from '../threadmap/threadMap.js';

/** Card id per folder of the visible cards. */
export type IdsByFolder = Map<string, string>;

/** Both ends of an overlay edge as card ids, or null when one end is not on screen. */
function ends(ids: IdsByFolder, e: { from: string; to: string }): { source: string; target: string } | null {
  const source = ids.get(e.from);
  const target = ids.get(e.to);
  return source && target ? { source, target } : null;
}

/** Check (and schematic) overlay edges. */
export function overlayRfEdges(overlay: readonly OverlayEdge[], ids: IdsByFolder, edgeType: string, focusId: string | null = null): Edge[] {
  return overlay.flatMap((o) => {
    const at = ends(ids, o);
    if (!at) return [];
    const plain = overlayLook(o);
    // The hovered (else selected) card's proven edges stand out; a finding keeps its color.
    const own = focusId !== null && (at.source === focusId || at.target === focusId) && o.status === 'ok';
    const look = own ? { ...plain, color: 'var(--accent)', width: 2, className: `${plain.className} edge-own` } : plain;
    return [
      {
        id: `overlay-${o.from}-${o.to}`,
        ...at,
        label: look.label,
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: look.color },
        style: { stroke: look.color, strokeWidth: look.width, strokeDasharray: look.dash },
        className: look.className,
      },
    ];
  });
}

export interface CodeEdgeLook {
  routeEdges: Set<string>;
  /** The hovered (else selected) visible card. */
  focusId: string | null;
  /** The pairs the check counts (see `countedPairs`). */
  counted: Set<string>;
  dense: boolean;
  edgeType: string;
  /** The routed points of an edge still at its laid-out ends. */
  points: (e: BundledEdge) => { x: number; y: number }[] | undefined;
  /** `from→to` card ids of the pairs an imported runtime trace saw. */
  runtime: ReadonlySet<string>;
}

/** The marks a code edge shows (see `MARK_STYLE`): the gap as a dash unless the edge is
 *  already dashed (inferred, uncounted, declared only), and the runtime color. */
export function codeEdgeMarks(e: BundledEdge, look: Pick<CodeEdgeLook, 'counted' | 'runtime'>): { keys: MarkKey[]; dash?: string; runtime: boolean } {
  const all = markKeys(unionMarks([e], look.runtime.has(edgeKey(e))));
  // The uncounted dash wins: the chart follows the check.
  const dashed = Boolean(e.inferred) || isUncounted(e, look.counted);
  const intent = e.kind === 'uses';
  const keys = all.filter((k) => k === 'runtime' || (!dashed && (!intent || k === 'no-code')));
  const gap = keys.find((k) => k === 'undeclared' || k === 'no-code');
  return { keys, dash: !dashed && !intent && gap ? MARK_STYLE[gap].dash : undefined, runtime: keys.includes('runtime') };
}

/** A code edge. Dense levels: only the focused card's own edges are strong, with labels. */
export function codeRfEdge(e: BundledEdge, i: number, look: CodeEdgeLook): Edge {
  const { routeEdges, focusId, counted, dense, edgeType } = look;
  const onRoute = routeEdges.has(edgeKey(e));
  const out = focusId !== null && e.from === focusId;
  const inc = focusId !== null && e.to === focusId;
  const strong = onRoute || out || inc;
  const faint = isUncounted(e, counted);
  const points = look.points(e);
  const marks = codeEdgeMarks(e, look);
  const idle = marks.runtime ? MARK_STYLE.runtime.color : 'var(--edge-idle)';
  const color = onRoute ? 'var(--edge-route)' : out ? 'var(--accent)' : inc ? 'var(--edge-in)' : idle;
  return {
    id: `${e.from}-${e.to}-${i}`,
    source: e.from,
    target: e.to,
    label: bundleLabel(e),
    type: points ? 'routed' : edgeType,
    data: points ? { points } : undefined,
    animated: onRoute,
    // Under the cards: routes never cross one, and a card must keep its clicks.
    zIndex: 0,
    markerEnd: { type: MarkerType.ArrowClosed, width: 12, height: 12, color },
    style: {
      stroke: color,
      strokeWidth: strong ? 2 : 1,
      opacity: Math.min(strong ? 1 : focusId !== null ? (dense ? 0.12 : 0.6) : dense ? 0.35 : 0.8, faint ? uncountedOpacity(strong) : 1),
      strokeDasharray: e.inferred || faint ? UNCOUNTED_DASH : e.kind === 'uses' ? '2 4' : marks.dash,
    },
    // Labels on hover only: the gaps between cards are too narrow for them.
    className: [faint ? `edge-faint ${UNCOUNTED_CLASS}` : 'edge-faint', ...marks.keys.map((k) => `mark-${k}`)].join(' '),
  };
}

/** The selected flow's steps. Playback: the picked step stands out, earlier steps stay, later steps fade. */
export function flowRfEdges(steps: readonly FlowStepEdge[], ids: IdsByFolder, edgeType: string, current: number | null): Edge[] {
  return steps.flatMap((f, i) => {
    const at = ends(ids, f);
    if (!at) return [];
    const style = FLOW_STEP_STYLE[f.verdict];
    const color = style.color;
    const emphasis = stepEmphasis(f.step, current);
    return [
      {
        id: `flow-${i}-${f.from}-${f.to}`,
        ...at,
        label: emphasis === 'ahead' ? undefined : style.note ? `${f.label} (${style.note})` : f.label,
        type: edgeType,
        animated: f.verdict === 'proven' && emphasis !== 'ahead',
        zIndex: emphasis === 'current' ? 900 : undefined,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color },
        style: {
          stroke: color,
          strokeWidth: emphasis === 'current' ? 3.4 : 2.2,
          strokeDasharray: style.dash,
          opacity: emphasis === 'ahead' ? 0.15 : 1,
        },
        className: `flow-edge flow-${emphasis}`,
      },
    ];
  });
}

/** Added and removed dependencies against the compare base. */
export function diffRfEdges(diff: readonly DiffEdge[], ids: IdsByFolder, edgeType: string): Edge[] {
  return diff.flatMap((d) => {
    const at = ends(ids, d);
    if (!at) return [];
    const { color, dash } = COMPARE_STYLE[d.change];
    return [
      {
        id: `diff-${d.from}-${d.to}`,
        ...at,
        label: d.change,
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color },
        style: { stroke: color, strokeWidth: 2.2, strokeDasharray: dash },
        className: 'diff-edge',
      },
    ];
  });
}

/** What one agent thread touched, requested and delegated. */
export function threadRfEdges(thread: readonly ThreadEdge[], ids: IdsByFolder, edgeType: string): Edge[] {
  return thread.flatMap((t) => {
    const at = ends(ids, t);
    if (!at) return [];
    const style = THREAD_EDGE_STYLE[t.kind];
    return [
      {
        id: `thread-${t.kind}-${t.from}-${t.to}`,
        ...at,
        label: threadEdgeLabel(t),
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: style.color },
        style: { stroke: style.color, strokeWidth: 2.2, strokeDasharray: style.dash },
        className: `thread-edge thread-${t.kind}`,
      },
    ];
  });
}

/** Calls seen in an imported runtime trace. */
export function runtimeRfEdges(runtime: readonly RuntimeOverlayEdge[], ids: IdsByFolder, edgeType: string): Edge[] {
  return runtime.flatMap((r) => {
    const at = ends(ids, r);
    if (!at) return [];
    const style = runtimeEdgeStyle(r);
    return [
      {
        id: `runtime-${r.from}-${r.to}`,
        ...at,
        label: runtimeEdgeLabel(r),
        ariaLabel: runtimeEdgeTitle(r),
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: style.color },
        style: { stroke: style.color, strokeWidth: style.width, strokeDasharray: style.dash },
        className: `runtime-edge${r.undeclared.length ? ' runtime-undeclared' : ''}`,
      },
    ];
  });
}

/** Pairs an imported runtime trace saw that are neither declared nor in code (card ids). */
export function runtimeOnlyRfEdges(pairs: readonly { from: string; to: string }[], edgeType: string): Edge[] {
  const { color, dash, width, label } = RUNTIME_ONLY_STYLE;
  return pairs.map((p) => ({
    id: `runtime-only-${p.from}-${p.to}`,
    source: p.from,
    target: p.to,
    label,
    type: edgeType,
    markerEnd: { type: MarkerType.ArrowClosed, width: 12, height: 12, color },
    style: { stroke: color, strokeWidth: width, strokeDasharray: dash, strokeLinecap: 'round' as const },
    className: 'runtime-only-edge',
  }));
}

/** Model-proposed links waiting for review, one edge per visible pair. */
export function proposalRfEdges(groups: Iterable<{ from: string; to: string; items: Proposal[] }>, ids: IdsByFolder, edgeType: string): Edge[] {
  return [...groups].flatMap((g) => {
    const at = ends(ids, g);
    if (!at) return [];
    return [
      {
        id: `proposal-${g.from}-${g.to}`,
        ...at,
        label: g.items.length > 1 ? `proposed ×${g.items.length}` : 'proposed',
        type: edgeType,
        markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: 'var(--edge-proposal)' },
        style: { stroke: 'var(--edge-proposal)', strokeWidth: 1.8, strokeDasharray: '3 4' },
        className: 'proposal-edge',
      },
    ];
  });
}

/** Red for the check's C0024 findings (an allowed one is not), else the selected edge stands out. */
export function markEdges(edges: Edge[], upward: Set<string> | null, selected: { from: string; to: string } | null): Edge[] {
  const isSelected = (e: Edge) => selected !== null && e.source === selected.from && e.target === selected.to;
  return edges.map((e) =>
    upward?.has(`${e.source}→${e.target}`) && canShowViolation(e) && !isSelected(e)
      ? {
          ...e,
          className: `${e.className ?? ''} edge-upward`.trim(),
          style: { ...e.style, stroke: 'var(--danger)', strokeWidth: 2.5 },
          markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: 'var(--danger)' },
        }
      : isSelected(e)
        ? {
            ...e,
            zIndex: 1000,
            className: `${e.className ?? ''} edge-selected`.trim(),
            style: { ...e.style, stroke: 'var(--select)', strokeWidth: 3 },
            markerEnd: { type: MarkerType.ArrowClosed, width: 14, height: 14, color: 'var(--select)' },
          }
        : e,
  );
}
