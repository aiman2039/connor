import { useMemo } from 'react';
import type { FlowEdge, FlowNode, GraphMode } from '../api/types.js';
import { EXTERNAL_KIND } from '../chart/componentLevel.js';
import { capFunctions, declaredStubs, isDeclaredEdge, isDense, showOutside, type OutsidePref } from '../chart/density.js';
import { layerEdges, levelNodes } from './levelNodes.js';

interface LevelInputs {
  nodes: FlowNode[];
  edges: FlowEdge[];
  levelKind: string;
  graphMode: GraphMode;
  traceOrder: string[];
  traceEdges: Set<string> | null;
  roleFilter: Set<string>;
  show: { hierarchy: boolean; dependency: boolean; dataFlow: boolean };
  chartLimit: number;
  revealedIds: Set<string>;
  hiddenIds: Set<string>;
  outsidePref: OutsidePref;
}

/** The cards and edges of the level on screen, after paging, hiding and the edge layers. */
export function useLevelView(i: LevelInputs) {
  const { nodes, edges, levelKind, graphMode, traceOrder, roleFilter, chartLimit, revealedIds, hiddenIds } = i;
  const { hierarchy, dependency, dataFlow } = i.show;
  // The component overview shows top-level components only; drilling shows one real folder level.
  const allLevelNodes = useMemo(
    () => levelNodes({ nodes, edges, levelKind, graphMode, traceOrder, roleFilter, showHierarchyEdges: hierarchy }),
    [levelKind, nodes, edges, graphMode, traceOrder, roleFilter, hierarchy],
  );
  // Large levels open in sections, so ELK never gets more than it can lay out quickly.
  const shownNodes = useMemo(() => {
    if (traceOrder.length > 0 || allLevelNodes.length <= chartLimit) return allLevelNodes;
    const first = capFunctions(allLevelNodes, edges, chartLimit);
    const shownIds = new Set(first.map((n) => n.id));
    return [...first, ...allLevelNodes.filter((n) => (revealedIds.has(n.id) || revealedIds.has(n.folder)) && !shownIds.has(n.id))];
  }, [allLevelNodes, edges, chartLimit, revealedIds, traceOrder.length]);
  // Dense level: many nodes or edges. Counted before outside stubs are hidden, so hiding
  // them does not switch the dense drawing off.
  const dense = useMemo(() => {
    const ids = new Set(shownNodes.map((n) => n.id));
    const count = edges.filter((e) => e.kind !== 'contains' && ids.has(e.from) && ids.has(e.to)).length;
    return isDense(shownNodes.length, count);
  }, [shownNodes, edges]);
  const hideOutside = graphMode === 'components' && !showOutside(i.outsidePref, dense);
  // `auto` still keeps the stubs a declared edge reaches, with their declared edges only.
  const keptStubs = useMemo(
    () =>
      hideOutside && i.outsidePref === 'auto'
        ? declaredStubs(edges, new Set(shownNodes.filter((n) => n.kind === EXTERNAL_KIND).map((n) => n.id)))
        : new Set<string>(),
    [hideOutside, i.outsidePref, edges, shownNodes],
  );
  const outsideCount = useMemo(() => shownNodes.filter((n) => n.kind === EXTERNAL_KIND && !keptStubs.has(n.id)).length, [shownNodes, keptStubs]);
  const visibleNodes = useMemo(
    () =>
      hiddenIds.size === 0 && !hideOutside
        ? shownNodes
        : shownNodes.filter((n) => !hiddenIds.has(n.id) && !(hideOutside && n.kind === EXTERNAL_KIND && !keptStubs.has(n.id))),
    [shownNodes, hiddenIds, hideOutside, keptStubs],
  );
  const visibleIds = useMemo(() => new Set(visibleNodes.map((n) => n.id)), [visibleNodes]);
  // Filter visible edges by active layer toggles
  const visibleEdges = useMemo(() => {
    const layered = layerEdges(edges, visibleIds, traceOrder.length > 0 ? i.traceEdges : null, i.show);
    if (keptStubs.size === 0) return layered;
    return layered.filter((e) => isDeclaredEdge(e) || !(keptStubs.has(e.from) || keptStubs.has(e.to)));
  }, [edges, visibleIds, levelKind, traceOrder.length, i.traceEdges, hierarchy, dependency, dataFlow, keptStubs]);
  const visibleFolders = useMemo(() => visibleNodes.map((n) => n.folder), [visibleNodes]);
  return { allLevelNodes, shownNodes, dense, hideOutside, outsideCount, visibleNodes, visibleIds, visibleEdges, visibleFolders };
}
