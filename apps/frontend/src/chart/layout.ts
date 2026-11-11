import type { ELK as ElkInstance } from 'elkjs/lib/elk-api.js';
import { bundleEdges, isDense } from './density.js';
import { edgeKey } from './chartView.js';
import { codeRank } from './componentLevel.js';
import { FRAME, groupOf, type Direction, type GridCard, type OverviewLayout, type Point } from './overviewLayout.js';
import type { FlowEdge, FlowNode } from '../api/types.js';

/** ELK is most of the bundle; load it on the first layout, not at page load. */
let elkPromise: Promise<ElkInstance> | null = null;
function loadElk(): Promise<ElkInstance> {
  elkPromise ??= typeof Worker === 'undefined' ? loadBundledElk() : loadWorkerElk();
  return elkPromise;
}

/** ELK in a Web Worker, so a large level does not freeze the page. */
async function loadWorkerElk(): Promise<ElkInstance> {
  const [{ default: ELK }, { default: workerUrl }] = await Promise.all([
    import('elkjs/lib/elk-api.js'),
    import('elkjs/lib/elk-worker.min.js?url'),
  ]);
  return new ELK({ workerFactory: () => new Worker(workerUrl) });
}

/** Tests run without `Worker`: the same ELK, on the calling thread. */
async function loadBundledElk(): Promise<ElkInstance> {
  const { default: ELK } = await import('elkjs/lib/elk.bundled.js');
  return new ELK();
}

export type Spacing = 'compact' | 'normal' | 'wide';

/** A small graph laid out by layered ELK with orthogonal routes (self-loops included).
 *  Sort the input first: the same input gives the same layout. */
export async function layoutBoxes(
  nodes: readonly { id: string; width: number; height: number }[],
  /** `label`: ELK reserves room for it and places it (it skips a label with no text). */
  edges: readonly { id: string; from: string; to: string; label?: { text: string; width: number; height: number } }[],
  direction: Direction = 'RIGHT',
): Promise<{ positions: Map<string, Point>; routes: Map<string, Point[]>; labels: Map<string, Point> }> {
  const elk = await loadElk();
  const laidOut = await elk.layout({
    id: 'root',
    layoutOptions: {
      'elk.algorithm': 'layered',
      'elk.direction': direction,
      'elk.randomSeed': '1',
      'elk.edgeRouting': 'ORTHOGONAL',
      'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
      'elk.spacing.nodeNode': '40',
      'elk.layered.spacing.nodeNodeBetweenLayers': '70',
      'elk.spacing.edgeLabel': '4',
      'elk.edgeLabels.inline': 'false',
    },
    children: nodes.map((n) => ({ ...n })),
    edges: edges.map((e) => ({
      id: e.id,
      sources: [e.from],
      targets: [e.to],
      ...(e.label ? { labels: [{ id: `${e.id}:label`, ...e.label }] } : {}),
    })),
  });
  const round = (p: { x: number; y: number }) => ({ x: Math.round(p.x), y: Math.round(p.y) });
  const positions = new Map((laidOut.children ?? []).map((c) => [c.id, round({ x: c.x ?? 0, y: c.y ?? 0 })]));
  const routes = new Map<string, Point[]>();
  const labels = new Map<string, Point>();
  for (const edge of laidOut.edges ?? []) {
    const section = edge.sections?.[0];
    if (section) routes.set(edge.id, [section.startPoint, ...(section.bendPoints ?? []), section.endPoint].map(round));
    const label = edge.labels?.[0];
    if (label) labels.set(edge.id, round({ x: (label.x ?? 0) + (label.width ?? 0) / 2, y: (label.y ?? 0) + (label.height ?? 0) / 2 }));
  }
  return { positions, routes, labels };
}

/** Most cards for which a level keeps its folder frames; denser levels need the room. */
const MAX_GROUPED_CARDS = 16;

interface ChartOptions {
  spacing?: Spacing;
  direction?: Direction;
  card: GridCard;
  /** Most cards in one layer. */
  columns: number;
  /** The drilled folder; empty at the top level. */
  base?: string;
  /** The chart's size: a dense level keeps the ELK result that fits it best. */
  pane?: { width: number; height: number };
  /** True once a newer layout has started: stop trying alternatives. */
  isStale?: () => boolean;
  /** Layer view: ELK partition per node id (0 = top). The level is laid out flat, one
   *  band per partition in layer order. */
  partitions?: ReadonlyMap<string, number>;
  /** Node ids in the model order ELK keeps (the schematic: band, tag, folder); others
   *  follow, code first. */
  order?: readonly string[];
}

/** Time a dense level may spend on alternatives. */
const DENSE_BUDGET_MS = 900;
/** Above this many links one layout is already slow: no alternatives. */
const DENSE_MAX_LINKS = 250;

/** The layerings a dense level may use: ELK's width limit differs per graph. */
const DENSE_TRIES = [
  { layering: 'MIN_WIDTH', bound: 3 },
  { layering: 'MIN_WIDTH', bound: 4 },
  { layering: 'MIN_WIDTH', bound: 5 },
  { layering: 'COFFMAN_GRAHAM', bound: 4 },
  { layering: 'COFFMAN_GRAHAM', bound: 5 },
].flatMap((t) => [
  { ...t, cycle: 'MODEL_ORDER' },
  { ...t, cycle: 'GREEDY' },
]);

/** Layer spacing: `[between nodes, between layers, between edges, edge to node]`. */
function spacingOptions(px: readonly [number, number, number, number], spacing: Spacing): Record<string, string> {
  const k = SCALE[spacing];
  const [node, layer, edge, edgeNode] = px.map((n) => String(Math.round(n * k))) as [string, string, string, string];
  return {
    'elk.spacing.nodeNode': node,
    'elk.layered.spacing.nodeNodeBetweenLayers': layer,
    'elk.spacing.edgeEdge': edge,
    'elk.layered.spacing.edgeEdgeBetweenLayers': edge,
    'elk.spacing.edgeNode': edgeNode,
    'elk.layered.spacing.edgeNodeBetweenLayers': edgeNode,
  };
}

const SCALE: Record<Spacing, number> = { compact: 0.75, normal: 1, wide: 1.4 };

/** Rows in reading order, for same-size cards with no links between them. */
function readingGrid(nodes: readonly FlowNode[], card: GridCard, columns: number, spacing: Spacing): OverviewLayout {
  const [gapX, gapY] = (card.height < 50 ? [16, 24] : [28, 36]).map((n) => Math.round(n * SCALE[spacing])) as [number, number];
  const positions = new Map(
    nodes.map((n, i) => [n.id, { x: (i % columns) * (card.width + gapX), y: Math.floor(i / columns) * (card.height + gapY) }]),
  );
  return { positions, routes: new Map(), grouped: false };
}

/**
 * ELK places the cards and routes the edges. A level with several folders gets one ELK
 * group per folder (drawn as frames); a dense or single-folder level is laid out flat with
 * tighter spacing, so its titles stay readable. Width is bounded by `columns`.
 */
export async function layoutChart(
  nodes: readonly FlowNode[],
  edges: readonly FlowEdge[],
  { spacing = 'normal', direction = 'DOWN', card, columns, base = '', pane, isStale, partitions, order }: ChartOptions,
): Promise<OverviewLayout> {
  const known = new Set(nodes.map((n) => n.id));
  const links = bundleEdges(
    edges.filter((e) => e.kind !== 'contains' && e.from !== e.to && known.has(e.from) && known.has(e.to)),
  ).sort((a, b) => edgeKey(a).localeCompare(edgeKey(b)));
  const modelOrder = new Map((order ?? []).map((id, i) => [id, i]));
  const rankOf = (n: FlowNode) => modelOrder.get(n.id) ?? modelOrder.size;
  const sorted = [...nodes].sort((a, b) => rankOf(a) - rankOf(b) || codeRank(a) - codeRank(b) || a.id.localeCompare(b.id));
  const groups = new Map<string, FlowNode[]>();
  for (const n of sorted) {
    const g = groupOf(n.folder, base);
    groups.set(g, [...(groups.get(g) ?? []), n]);
  }
  const layered = Boolean(partitions?.size);
  const grouped = !layered && groups.size > 1 && nodes.length < MAX_GROUPED_CARDS;
  if (links.length === 0 && !grouped && !layered) return readingGrid(sorted, card, Math.max(1, columns), spacing);
  // With no links, layered ELK fills rows bottom-up; packing keeps reading order in the frames.
  const packing = { 'elk.algorithm': 'rectpacking', 'elk.spacing.nodeNode': '28' };
  const packed = links.length === 0 && !layered;
  // Dense: edges share their end points and run together, not one lane each (#717).
  const merged = !grouped && isDense(nodes.length, links.length);
  const size = { width: card.width, height: card.height };
  const elk = await loadElk();
  const run = (layering: string, bound: number, cycle: string) =>
    elk.layout({
      id: 'root',
      layoutOptions: packed ? packing : {
        'elk.algorithm': 'layered',
        'elk.direction': direction,
        'elk.randomSeed': '1',
        'elk.edgeRouting': 'ORTHOGONAL',
        'elk.separateConnectedComponents': 'false',
        'elk.layered.mergeEdges': merged ? 'true' : 'false',
        'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
        'elk.layered.nodePlacement.strategy': 'NETWORK_SIMPLEX',
        'elk.layered.layering.strategy': layering,
        'elk.layered.layering.minWidth.upperBoundOnWidth': String(bound),
        'elk.layered.layering.coffmanGraham.layerBound': String(bound),
        'elk.layered.cycleBreaking.strategy': cycle,
        ...(grouped ? { 'elk.hierarchyHandling': 'INCLUDE_CHILDREN' } : {}),
        ...(layered ? { 'elk.partitioning.activate': 'true' } : {}),
        ...spacingOptions(grouped ? [40, 56, 10, 20] : card.height < 50 ? [16, 24, 4, 8] : [28, 36, 6, 12], spacing),
      },
      children: grouped
        ? [...groups].map(([g, members]) => ({
            id: `group:${g}`,
            layoutOptions: { ...(packed ? packing : {}), 'elk.padding': `[top=${FRAME.top},left=${FRAME.side},bottom=${FRAME.bottom},right=${FRAME.side}]` },
            children: members.map((n) => ({ id: n.id, ...size })),
          }))
        : sorted.map((n) => ({
            id: n.id,
            ...size,
            ...(layered ? { layoutOptions: { 'elk.partitioning.partition': String(partitions!.get(n.id) ?? 0) } } : {}),
          })),
      edges: links.map((e) => ({ id: edgeKey(e), sources: [e.from], targets: [e.to] })),
    });
  // ELK throws on some graph and option pairs; such a try is skipped.
  const attempt = (layering: string, bound: number, cycle: string) => run(layering, bound, cycle).catch(() => null);
  // With partitions, the MIN_WIDTH try ran ELK out of memory in a test; the layer view uses NETWORK_SIMPLEX.
  let laidOut = layered
    ? await run('NETWORK_SIMPLEX', columns, 'GREEDY')
    : ((await attempt('MIN_WIDTH', columns, grouped ? 'GREEDY' : 'MODEL_ORDER')) ?? (await run('NETWORK_SIMPLEX', columns, 'GREEDY')));
  if (!grouped && !layered && pane && nodes.length >= MAX_GROUPED_CARDS && links.length <= DENSE_MAX_LINKS) {
    const fit = (g: typeof laidOut) => Math.min(pane.width / (g.width ?? 1), pane.height / (g.height ?? 1));
    const started = performance.now();
    for (const t of DENSE_TRIES) {
      if (isStale?.() || performance.now() - started > DENSE_BUDGET_MS) break;
      const next = await attempt(t.layering, t.bound, t.cycle);
      if (next && fit(next) > fit(laidOut)) laidOut = next;
    }
  }

  // ELK gives shapes relative to their parent and edges relative to their container.
  const origin = new Map<string, Point>([['root', { x: 0, y: 0 }]]);
  const positions = new Map<string, Point>();
  const routes = new Map<string, Point[]>();
  type Shape = NonNullable<typeof laidOut.children>[number];
  const place = (parent: Shape | typeof laidOut, at: Point) => {
    for (const child of parent.children ?? []) {
      const point = { x: at.x + (child.x ?? 0), y: at.y + (child.y ?? 0) };
      origin.set(child.id, point);
      if (child.children?.length) place(child, point);
      else positions.set(child.id, { x: Math.round(point.x), y: Math.round(point.y) });
    }
  };
  place(laidOut, { x: 0, y: 0 });
  const readEdges = (parent: Shape | typeof laidOut) => {
    for (const edge of parent.edges ?? []) {
      const section = edge.sections?.[0];
      if (!section) continue;
      const base2 = origin.get((edge as { container?: string }).container ?? 'root') ?? { x: 0, y: 0 };
      routes.set(
        edge.id,
        [section.startPoint, ...(section.bendPoints ?? []), section.endPoint].map((p) => ({
          x: Math.round(p.x + base2.x),
          y: Math.round(p.y + base2.y),
        })),
      );
    }
    for (const child of parent.children ?? []) readEdges(child);
  };
  readEdges(laidOut);
  return { positions, routes, grouped };
}
