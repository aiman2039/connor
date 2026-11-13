import type { Node } from '@xyflow/react';
import type { CheckCoverage, FlowNode, GraphMode } from '../api/types.js';
import { backdropNode } from '../chart/FrameNode.js';
import type { BoundaryMark, NodeDetail } from '../chart/BriefNode.js';
import { dimmedForStale, edgeKey, staleBadge } from '../chart/chartView.js';
import type { statementCounts } from '../chart/claims.js';
import { cardFace, cardStatus } from '../archview/cardStatus.js';
import { componentCoverage } from '../claims/coverage.js';
import type { BundledEdge, Neighborhood } from '../chart/density.js';
import { type NodeUi, freshUi } from '../chart/nodeUi.js';
import { frameBoxes, type GridCard, type OverviewLayout } from '../chart/overviewLayout.js';
import type { TrendSeries } from '../chart/trend.js';
import { hasNoBoundary } from '../claims/coverage.js';
import { planDims, planMark, type PlanMap } from '../threadmap/planMap.js';
import { threadMark, type ThreadMap } from '../threadmap/threadMap.js';

type Point = { x: number; y: number };

/** Folder frames behind the cards, when ELK kept each folder together. */
export function frameRfNodes(
  nodes: readonly FlowNode[],
  positions: Map<string, Point>,
  layout: OverviewLayout | null,
  { overview, card, base }: { overview: boolean; card: GridCard; base: string },
): Node[] {
  if (!overview || !layout?.grouped) return [];
  const items = nodes.flatMap((n) => {
    const p = positions.get(n.id);
    return p ? [{ folder: n.folder, ...p }] : [];
  });
  return frameBoxes(items, { card, base }).map((f) => backdropNode({ ...f, type: 'frame', data: { label: f.label }, zIndex: -1 }));
}

/** The laid-out route of an edge whose two cards are still where the layout put them. */
export function routedPoints(
  e: BundledEdge,
  positions: Map<string, Point>,
  layout: OverviewLayout | null,
  edgeType: string,
): Point[] | undefined {
  if (!layout || edgeType !== 'smoothstep') return undefined;
  const atLayout = (id: string) => {
    const a = positions.get(id);
    const b = layout.positions.get(id);
    return a && b && a.x === b.x && a.y === b.y;
  };
  return atLayout(e.from) && atLayout(e.to) ? layout.routes.get(edgeKey(e)) : undefined;
}

/** Everything a card shows besides its own node. */
export interface CardContext {
  ui: Record<string, NodeUi>;
  positions: Map<string, Point>;
  selectedId: string | null;
  selectedIds: Set<string>;
  searchHit: string | null;
  card: GridCard;
  graphMode: GraphMode;
  faces: Map<string, string> | undefined;
  /** Folder → the `icon` its spec names (#824). */
  icons?: ReadonlyMap<string, string>;
  /** Component folder → its hue (`componentHues`). */
  hues?: ReadonlyMap<string, string>;
  rootChildCounts: Record<string, number>;
  focus: Neighborhood | null;
  routeNodes: Set<string>;
  staleShade: boolean;
  dense: boolean;
  boundaries: Map<string, BoundaryMark>;
  searchDim: Set<string> | null;
  nodeDetail: NodeDetail;
  degrees: Map<string, { in: number; out: number }>;
  /** Dense levels: hub id → undeclared incoming edges drawn on focus only (`hubFanIn`). */
  hubs: ReadonlyMap<string, number>;
  /** Cards of `shared` components (#723), also in `hubs` with their fan-in. */
  shared: ReadonlySet<string>;
  findingCodes: Map<string, string[]>;
  holdsCounts: ReturnType<typeof statementCounts>;
  heat: Map<string, number>;
  trendSeries: Map<string, TrendSeries>;
  added: Set<string> | undefined;
  inFlow: Set<string> | undefined;
  overlayActive: boolean;
  coverage: CheckCoverage | undefined;
  /** Folders of the components with a `.connor.md` block; null before a check ran. */
  specFolders: ReadonlySet<string> | null;
  thread: ThreadMap | null;
  plan: PlanMap | null;
  direction: 'DOWN' | 'RIGHT';
  onDrillIn: (n: FlowNode) => void;
}

/** One chart card. */
export function cardRfNode(n: FlowNode, c: CardContext): Node {
  const u = c.ui[n.id] ?? freshUi(n.status);
  const components = c.graphMode === 'components';
  return {
    id: n.id,
    type: 'brief',
    position: c.positions.get(n.id) ?? { x: n.x, y: n.y },
    selected: n.id === c.selectedId || c.selectedIds.has(n.id),
    className: n.id === c.searchHit ? 'search-hit' : undefined,
    measured: { width: c.card.width, height: c.card.height },
    data: {
      title: n.title,
      folder: n.folder,
      oneLiner: n.oneLiner,
      kind: n.kind ?? 'folder',
      line: n.line ?? null,
      language: n.language ?? null,
      status: u.status,
      hasAgentsMd: n.hasAgentsMd,
      hasConnorFile: n.hasConnorFile,
      rules: c.faces?.get(n.folder) || undefined,
      childCount: n.childCount || c.rootChildCounts[n.slug] || 0,
      commentCount: u.comments.length,
      impacted: c.focus?.outgoing.has(n.id) ?? false,
      upstream: c.focus?.incoming.has(n.id) ?? false,
      onRoute: c.routeNodes.has(n.id),
      ...staleBadge(n, components),
      dimmed: (components && dimmedForStale(n, c.staleShade)) || (c.dense && c.focus !== null && !c.focus.nodes.has(n.id) && !c.boundaries.has(n.folder)) || (c.searchDim !== null && !c.searchDim.has(n.id)) || (c.plan !== null && planDims(c.plan, n.folder)),
      dense: c.nodeDetail !== 'full',
      cardSize: { width: c.card.width, height: c.card.height },
      fanIn: c.degrees.get(n.id)?.in ?? 0,
      fanOut: c.degrees.get(n.id)?.out ?? 0,
      hubIn: c.hubs.get(n.id) ?? 0,
      shared: c.shared.has(n.id),
      findings: c.findingCodes.get(n.folder) ?? [],
      statements: c.holdsCounts.get(n.folder),
      heat: c.heat.get(n.folder) ?? 0,
      trend: c.trendSeries.get(n.folder),
      added: c.added?.has(n.folder) ?? false,
      inFlow: c.inFlow?.has(n.folder) ?? false,
      boundary: c.boundaries.get(n.folder),
      icon: c.icons?.get(n.folder),
      hue: c.hues?.get(n.folder),
      face:
        components && (n.kind ?? 'folder') === 'folder'
          ? cardFace(cardStatus(n, c.specFolders ? c.specFolders.has(n.folder) : null), componentCoverage(c.coverage, n.folder)?.percent ?? null)
          : undefined,
      noBoundary: c.overlayActive && components && n.folder !== '.' && hasNoBoundary(c.coverage, n.folder),
      thread: c.thread ? threadMark(c.thread, n.folder) : undefined,
      plan: c.plan ? planMark(c.plan, n.folder) : undefined,
      direction: c.direction,
      detail: c.nodeDetail,
      onDrillIn: () => c.onDrillIn(n),
    },
  };
}
