import type { Edge } from '@xyflow/react';
import type { CheckDiagnostic, EdgeMark, FlowEdge, FlowNode } from '../api/types.js';
import type { DiffEdge, FlowStepEdge, Proposal } from '../chart/chartView.js';
import { uncoveredEdges, type OverlayEdge } from '../chart/claims.js';
import { bundleEdges, degrees, neighborhood, withoutHubFanIn, type BundledEdge } from '../chart/density.js';
import type { OverviewLayout } from '../chart/overviewLayout.js';
import type { RuntimeOverlayEdge } from '../chart/runtimeView.js';
import { countedPairs, isUncounted } from '../counted/counted.js';
import { layerBreaks } from '../layers/layers.js';
import type { ThreadEdge } from '../threadmap/threadMap.js';
import { edgeShown, overlayMarks, runtimeOnlyPairs, unionMarks, type MarkKey } from '../lens/marks.js';
import { codeEdgeMarks, codeRfEdge, diffRfEdges, flowRfEdges, markEdges, overlayRfEdges, proposalRfEdges, runtimeOnlyRfEdges, runtimeRfEdges, threadRfEdges } from './chartEdges.js';
import { routedPoints } from './chartNodes.js';
import { edgeKey } from '../chart/chartView.js';

/** The code edges drawn under the overlays, and the focused card's neighbourhood. */
export function codeEdgeModel(i: {
  visibleEdges: FlowEdge[];
  /** A flow, compare, runtime or schematic overlay replaces the code edges. */
  replaced: boolean;
  overlayActive: boolean;
  overlayEdges: readonly OverlayEdge[];
  folderById: Map<string, string>;
  /** The schematic's links: degrees and the focused card's neighbours follow them. */
  schematicLinks: { from: string; to: string }[] | undefined;
  hoverId: string | null;
  selectedId: string | null;
  visibleIds: Set<string>;
  /** Dense levels: widely used cards whose undeclared fan-in shows on focus only. */
  hubs: ReadonlyMap<string, number>;
  /** Cards of `shared` components: their fan-in shows on focus only, declared or not. */
  shared: ReadonlySet<string>;
}) {
  // The check overlay colors the code edges; it does not replace them.
  const baseEdges = (
    i.replaced
      ? i.visibleEdges.filter((e) => e.kind === 'contains')
      : i.overlayActive
        ? uncoveredEdges(i.visibleEdges, i.overlayEdges, (id) => i.folderById.get(id))
        : i.visibleEdges
  ).filter((e) => e.kind !== 'proposed');
  // Dense levels: one edge per connected pair, and only the hovered (else selected) node's
  // own edges drawn strong, with labels; everything else faint.
  const bundled: BundledEdge[] = bundleEdges(baseEdges);
  const depEdges = bundled.filter((e) => e.kind !== 'contains');
  const focusEdges = i.schematicLinks ?? depEdges;
  const nodeDegrees = degrees(focusEdges);
  const focusId = [i.hoverId, i.selectedId].find((id) => id !== null && i.visibleIds.has(id)) ?? null;
  const focus = focusId ? neighborhood(focusEdges, focusId) : null;
  const drawnEdges = withoutHubFanIn(bundled, i.hubs, focusId, i.shared);
  return { drawnEdges, depEdges, nodeDegrees, focusId, focus };
}

/** Every edge on the canvas: code edges, then each overlay; upward and selected marked. */
export function canvasRfEdges(i: {
  drawnEdges: BundledEdge[];
  visibleEdges: FlowEdge[];
  visibleNodes: FlowNode[];
  routeEdges: Set<string>;
  focusId: string | null;
  dense: boolean;
  edgeType: string;
  positions: Map<string, { x: number; y: number }>;
  layout: OverviewLayout | null;
  overlayEdges: readonly OverlayEdge[];
  flowEdges: readonly FlowStepEdge[];
  flowCurrent: number | null;
  threadEdges: readonly ThreadEdge[];
  diffEdges: readonly DiffEdge[];
  runtimeEdges: readonly RuntimeOverlayEdge[];
  /** Every pair of the imported runtime trace between visible folders, any lens. */
  runtimeSeen: readonly { from: string; to: string }[];
  /** Declared `uses` and flow steps between cards (card ids) that have no code edge. */
  declared: readonly { from: string; to: string }[];
  proposals: Map<string, { from: string; to: string; items: Proposal[] }>;
  /** The C0024 findings to draw red; null when no layer layout is on. */
  diagnostics: readonly CheckDiagnostic[] | null;
  selectedEdge: { from: string; to: string } | null;
  /** `Show edges`: an edge known only from hidden marks is not drawn (findings always are). */
  shownMarks: ReadonlySet<EdgeMark>;
}): { edges: Edge[]; uncounted: number; upward: Set<string> | null; marks: Set<MarkKey>; runtimeOnly: { from: string; to: string }[] } {
  const { edgeType } = i;
  const ids = new Map(i.visibleNodes.map((n) => [n.folder, n.id]));
  // The chart follows the check: an edge it does not count is faint and never red.
  const counted = countedPairs(i.visibleEdges);
  const uncounted = i.drawnEdges.filter((e) => isUncounted(e, counted)).length;
  const runtime = new Set(i.runtimeSeen.flatMap((r) => (ids.has(r.from) && ids.has(r.to) ? [`${ids.get(r.from)}→${ids.get(r.to)}`] : [])));
  const shows = (marks: ReadonlySet<EdgeMark>) => edgeShown(marks, i.shownMarks);
  const drawnEdges = i.drawnEdges.filter((e) => shows(unionMarks([e], runtime.has(edgeKey(e)))));
  const overlayEdges = i.overlayEdges.filter((o) => shows(overlayMarks(o.status)));
  const runtimeShown = i.shownMarks.has('runtime');
  const look = { routeEdges: i.routeEdges, focusId: i.focusId, counted, dense: i.dense, edgeType, runtime, points: (e: BundledEdge) => routedPoints(e, i.positions, i.layout, edgeType) };
  const marks = new Set(drawnEdges.filter((e) => e.kind !== 'contains').flatMap((e) => codeEdgeMarks(e, look).keys));
  // The chart follows the check: only its C0024 findings go red (an allowed one is not).
  const upward = i.diagnostics ? layerBreaks(i.diagnostics, i.visibleNodes) : null;
  // Seen at runtime with nothing else behind it (the Runtime lens draws its own edges).
  const idPair = (e: { from: string; to: string }) => (ids.has(e.from) && ids.has(e.to) ? [{ from: ids.get(e.from)!, to: ids.get(e.to)! }] : []);
  const runtimeOnly =
    i.runtimeEdges.length > 0
      ? []
      : runtimeOnlyPairs(i.runtimeSeen.flatMap(idPair), [...i.visibleEdges.filter((e) => e.kind !== 'contains' && e.kind !== 'proposed'), ...i.declared, ...i.overlayEdges.flatMap(idPair)]);
  const edges = markEdges(
    [
      ...drawnEdges.map((e, n) => codeRfEdge(e, n, look)),
      ...overlayRfEdges(overlayEdges, ids, edgeType, i.focusId),
      ...flowRfEdges(i.flowEdges, ids, edgeType, i.flowCurrent),
      ...threadRfEdges(i.threadEdges, ids, edgeType),
      ...diffRfEdges(i.diffEdges, ids, edgeType),
      ...runtimeRfEdges(runtimeShown ? i.runtimeEdges : [], ids, edgeType),
      ...runtimeOnlyRfEdges(runtimeShown ? runtimeOnly : [], edgeType),
      ...proposalRfEdges(i.proposals.values(), ids, edgeType),
    ],
    upward,
    i.selectedEdge,
  );
  return { edges, uncounted, upward, marks, runtimeOnly };
}
