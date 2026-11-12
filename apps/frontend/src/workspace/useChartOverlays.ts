import { useMemo, useState } from 'react';
import type { AgentThreadHeader, CheckResponse, FindingsTrend, FlowEdge, FlowNode, GraphDiff, GraphMode, HeatReport, RuntimeReport } from '../api/types.js';
import type { BoundaryMark } from '../chart/BriefNode.js';
import { compareOverlay, findingsByFolder, flowKey, flowOverlay, heatByFolder, proposalsByVisiblePair, type Proposal } from '../chart/chartView.js';
import { boundaryMarks, claimsOverlay, placeClaims, statementCounts } from '../chart/claims.js';
import { runtimeOverlay } from '../chart/runtimeView.js';
import { trendByFolder, type TrendSeries } from '../chart/trend.js';
import { hiddenFilterName } from '../claims/panel.js';
import { playbackSteps } from '../flowplay/playback.js';
import { layerPartitions, type LayerModel } from '../layers/layers.js';
import { lensView, type Lens } from '../lens/lens.js';
import { schematicView, shownEdges } from '../schematic/schematic.js';
import { usePlanMapData } from '../threadmap/PlanControls.js';
import { planMap } from '../threadmap/planMap.js';
import { useThreadMapData } from '../threadmap/ThreadControls.js';
import { threadMap } from '../threadmap/threadMap.js';

interface OverlayInputs {
  graphMode: GraphMode;
  lens: Lens;
  checkData: CheckResponse | null;
  nodes: FlowNode[];
  edges: FlowEdge[];
  visibleNodes: FlowNode[];
  visibleEdges: FlowEdge[];
  visibleFolders: string[];
  layers: LayerModel;
  /** Layer view on, and the specs have layers. */
  byLayer: boolean;
  selectedFlow: string;
  overlayThread: string;
  /** The thread whose plan the plan lens draws ('' = none), and the picked step. */
  overlayPlan: string;
  /** Bumped when the user saved the plan: it loads again. */
  planNonce?: number;
  planStep: number | null;
  agentThreads: AgentThreadHeader[];
  notifyError: (e: unknown) => void;
  diffData: GraphDiff | null;
  runtimeData: RuntimeReport | null;
  runtimeCompare: boolean;
  heatData: HeatReport | null;
  trendData: FindingsTrend | null;
  showBoundaries: boolean;
  selectedId: string | null;
  roleFilter: Set<string>;
  hiddenIds: Set<string>;
}

/** What the active lens draws over the visible cards: check, flow, compare, runtime,
 *  thread and schematic overlays, card marks, and where each claim is placed. */
export function useChartOverlays(i: OverlayInputs) {
  const { graphMode, checkData, visibleFolders, visibleNodes, layers } = i;
  const components = graphMode === 'components';
  /** Layer view: ELK partition per visible node, and the edges that go up a layer. */
  const layerParts = useMemo(
    () => (i.byLayer && components ? layerPartitions(visibleNodes, layers) : null),
    [i.byLayer, graphMode, visibleNodes, layers],
  );
  const checkEdges = useMemo(
    () =>
      checkData && components
        ? claimsOverlay(checkData.claims, checkData.exceptions, checkData.diagnostics, visibleFolders, checkData.cycles)
        : null,
    [checkData, graphMode, visibleFolders],
  );
  const flowAll = useMemo(() => {
    if (!i.selectedFlow || !checkData || !components) return null;
    for (const spec of checkData.specs) {
      for (const flow of spec.flows) {
        if (flowKey(spec, flow) === i.selectedFlow) {
          return {
            ...flowOverlay(spec, flow, checkData.claims, visibleFolders),
            steps: playbackSteps(spec, flow, checkData.claims),
            title: `${spec.component}: ${flow.name}`,
          };
        }
      }
    }
    return null;
  }, [i.selectedFlow, checkData, graphMode, visibleFolders]);
  const threadData = useThreadMapData(i.overlayThread, i.agentThreads, i.notifyError);
  const threadAll = useMemo(
    () => (threadData && components ? threadMap(threadData, visibleFolders) : null),
    [threadData, graphMode, visibleFolders],
  );
  const planData = usePlanMapData(i.overlayPlan, i.agentThreads, i.planNonce);
  const planAll = useMemo(
    () => (planData && components ? planMap(planData, visibleFolders, i.planStep) : null),
    [planData, graphMode, visibleFolders, i.planStep],
  );
  const diffAll = useMemo(
    () => (i.diffData && components ? compareOverlay(i.diffData, visibleFolders) : null),
    [i.diffData, graphMode, visibleFolders],
  );
  const runtimeAll = useMemo(
    () =>
      i.runtimeData && components
        ? runtimeOverlay(i.runtimeData.edges, visibleFolders, i.runtimeCompare ? (checkData?.intents ?? null) : null)
        : null,
    [i.runtimeData, i.runtimeCompare, checkData, graphMode, visibleFolders],
  );
  // The lens picks what is drawn; switching it keeps the layout, selection and drill level.
  const view = lensView(components ? i.lens : 'structure', {
    check: checkEdges,
    flow: flowAll,
    compare: diffAll,
    runtime: runtimeAll,
    thread: threadAll,
    plan: planAll,
  });
  // Schematic: bands, model order and edges come from the rules, not from the code.
  const schematic = useMemo(
    () =>
      view.schematic && checkData && checkEdges
        ? schematicView({ nodes: visibleNodes, overlay: checkEdges, claims: checkData.claims, specs: checkData.specs, layers, code: i.visibleEdges })
        : null,
    [view.schematic, checkData, checkEdges, visibleNodes, layers, i.visibleEdges],
  );
  const layoutParts = view.schematic ? (schematic?.partitions ?? null) : layerParts;
  // The arrow budget: proven `uses` one band down are hidden until asked for.
  const [adjacentOn, setAdjacentOn] = useState(false);
  const shown = useMemo(() => shownEdges(schematic, adjacentOn), [schematic, adjacentOn]);
  const overlayActive = view.check !== null && checkData !== null;
  const overlayEdges = shown.edges ?? view.check ?? [];
  const heat = useMemo(
    () => (i.heatData && view.shade ? heatByFolder(i.heatData.components, visibleFolders) : new Map<string, number>()),
    [i.heatData, view.shade, visibleFolders],
  );
  const trendSeries = useMemo(
    () => (i.trendData && view.shade ? trendByFolder(i.trendData, visibleFolders) : new Map<string, TrendSeries>()),
    [i.trendData, view.shade, visibleFolders],
  );
  const folderById = useMemo(() => new Map(i.nodes.map((n) => [n.id, n.folder])), [i.nodes]);
  const proposals = useMemo(
    () =>
      components
        ? proposalsByVisiblePair(i.edges, (id) => folderById.get(id), visibleFolders)
        : new Map<string, { from: string; to: string; items: Proposal[] }>(),
    [graphMode, i.edges, folderById, visibleFolders],
  );
  const findingCodes = useMemo(
    () => (overlayActive ? findingsByFolder(checkData.diagnostics, visibleFolders) : new Map<string, string[]>()),
    [overlayActive, checkData, visibleFolders],
  );
  // `holds 3/5` on the cards whose spec has statements.
  const holdsCounts = useMemo(() => statementCounts(checkData?.claims, overlayActive), [overlayActive, checkData]);
  // Boundaries: the proven `never` rules of the selected card, as marks on cards.
  const boundariesOn = overlayActive && i.showBoundaries;
  const boundaryOf = boundariesOn ? (visibleNodes.find((n) => n.id === i.selectedId)?.folder ?? null) : null;
  const boundaries = useMemo(() => {
    const marks = new Map<string, BoundaryMark>();
    if (!boundaryOf || !checkData) return marks;
    const { forbidden, forbiddenFor } = boundaryMarks(checkData.claims, boundaryOf, visibleFolders);
    for (const folder of forbiddenFor) marks.set(folder, 'for');
    for (const m of forbidden) marks.set(m.folder, m.direct ? 'direct' : 'never');
    return marks;
  }, [boundaryOf, checkData, visibleFolders]);
  // Where each claim of the check is on this view: drawn, rolled in, or hidden by a filter.
  const claimPlacements = useMemo(() => {
    if (!checkData || !components) return null;
    const hiddenFilter = hiddenFilterName(i.roleFilter.size > 0, i.hiddenIds.size > 0);
    return placeClaims(checkData.claims, { visible: visibleFolders, selectedFlow: i.selectedFlow, hiddenFilter, boundaryOf, quiet: shown.quiet });
  }, [checkData, graphMode, visibleFolders, i.selectedFlow, i.roleFilter, i.hiddenIds, boundaryOf, shown]);

  return {
    view,
    /** The loaded plan of the plan lens's thread; `null` = none. */
    planProposal: planData?.proposal ?? null,
    /** The imported trace's edges on the visible cards, whatever the lens (edge marks). */
    runtimeAll,
    layerParts,
    schematic,
    layoutParts,
    adjacentOn,
    setAdjacentOn,
    shown,
    overlayActive,
    overlayEdges,
    heat,
    trendSeries,
    folderById,
    proposals,
    findingCodes,
    holdsCounts,
    boundariesOn,
    boundaryOf,
    boundaries,
    claimPlacements,
  };
}
