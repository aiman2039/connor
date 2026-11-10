import { codeRank } from './componentLevel.js';
import { edgeKey } from './chartView.js';
import type { FlowEdge } from '../api/types.js';

/** A level with at least this many nodes is dense. */
export const DENSE_NODES = 16;
/** A level with at least this many edges is dense. */
export const DENSE_EDGES = 40;
/** Smallest card title an automatic fit may draw. */
export const MIN_TITLE_PX = 11;
/** Lowest zoom of an automatic fit for cards with `titlePx` titles. */
export function readableZoom(titlePx: number): number {
  return MIN_TITLE_PX / titlePx;
}
/** Cards a chart level opens with, and how many "Show more" adds. */
export const CHART_PAGE = 32;
/** Most cards a level ever draws: layout time grows quickly beyond this. */
export const CHART_MAX = 128;

/** The first cards to show: entry points take half the room, the most connected cards
 *  the rest, so the view has links to follow. */
export function capFunctions<T extends { id: string; entry?: boolean; kind?: string | null; folder?: string }>(
  nodes: readonly T[],
  edges: readonly { from: string; to: string }[],
  limit = CHART_PAGE,
): T[] {
  const links = new Map<string, number>();
  for (const e of edges) {
    links.set(e.from, (links.get(e.from) ?? 0) + 1);
    links.set(e.to, (links.get(e.to) ?? 0) + 1);
  }
  const byLinks = [...nodes].sort((a, b) => codeRank(a) - codeRank(b) || (links.get(b.id) ?? 0) - (links.get(a.id) ?? 0) || a.id.localeCompare(b.id));
  const entries = byLinks.filter((n) => n.entry).slice(0, Math.ceil(limit / 2));
  const taken = new Set(entries.map((n) => n.id));
  return [...entries, ...byLinks.filter((n) => !taken.has(n.id)).slice(0, limit - entries.length)];
}

/** Longest edge label on a dense level; the edge inspector has the whole text. */
export const DENSE_LABEL_MAX = 26;
/** Dense card size (CSS `.brief-node.dense`); the layout uses it. */
export const DENSE_CARD = { width: 176, height: 52 };

/** True when a level has too many nodes or edges to draw every edge at full strength. */
export function isDense(nodes: number, edges: number): boolean {
  return nodes >= DENSE_NODES || edges >= DENSE_EDGES;
}

/** Stubs for outside components: `auto` hides them on dense levels. */
export type OutsidePref = 'auto' | 'show' | 'hide';

export function showOutside(pref: OutsidePref, dense: boolean): boolean {
  return pref === 'show' || (pref === 'auto' && !dense);
}

/** One drawn edge for all edges between the same two nodes in the same direction. */
export interface BundledEdge extends FlowEdge {
  /** Number of edges merged into this one. */
  count: number;
}

/** Merges parallel edges (same `from` and `to`, any kind). Kind, label and data type of
 *  the first edge win; the bundle is inferred only when every edge in it is, and carries
 *  the marks of all of them. Edge order is kept (first appearance). */
export function bundleEdges(edges: readonly FlowEdge[]): BundledEdge[] {
  const out = new Map<string, BundledEdge>();
  for (const e of edges) {
    const key = edgeKey(e);
    const prev = out.get(key);
    if (!prev) {
      out.set(key, { ...e, count: 1 });
      continue;
    }
    prev.count += 1;
    prev.inferred = Boolean(prev.inferred && e.inferred);
    prev.label ??= e.label ?? null;
    prev.dataType ??= e.dataType ?? null;
    if (e.marks?.length) prev.marks = [...new Set([...(prev.marks ?? []), ...e.marks])];
    // A code edge describes the pair better than a declared `uses`.
    if (prev.kind === 'uses' && e.kind !== 'uses') prev.kind = e.kind;
  }
  return [...out.values()];
}

/** Label of a bundled edge: its text (cut to `DENSE_LABEL_MAX`), plus `×N` when it
 *  stands for more than one edge. */
export function bundleLabel(edge: Pick<BundledEdge, 'count' | 'label' | 'dataType'>): string | undefined {
  const full = edge.dataType ?? edge.label ?? '';
  const text = full.length > DENSE_LABEL_MAX ? `${full.slice(0, DENSE_LABEL_MAX - 1).trimEnd()}…` : full;
  if (edge.count <= 1) return text || undefined;
  return text ? `${text} ×${edge.count}` : `×${edge.count}`;
}

/** Direct neighbors of `id`: the edges in and out of it and the nodes at their other end. */
export interface Neighborhood {
  /** `id` and every node one edge away. */
  nodes: Set<string>;
  /** Nodes `id` has an edge to. */
  outgoing: Set<string>;
  /** Nodes with an edge to `id`. */
  incoming: Set<string>;
  /** `edgeKey` of every edge touching `id`. */
  edges: Set<string>;
}

export function neighborhood(edges: readonly Pick<FlowEdge, 'from' | 'to'>[], id: string): Neighborhood {
  const n: Neighborhood = { nodes: new Set([id]), outgoing: new Set(), incoming: new Set(), edges: new Set() };
  for (const e of edges) {
    if (e.from === e.to) continue;
    if (e.from === id) {
      n.outgoing.add(e.to);
      n.nodes.add(e.to);
      n.edges.add(edgeKey(e));
    } else if (e.to === id) {
      n.incoming.add(e.from);
      n.nodes.add(e.from);
      n.edges.add(edgeKey(e));
    }
  }
  return n;
}

/** Fan-in and fan-out per node, counting each connected pair once per direction. */
export function degrees(edges: readonly Pick<FlowEdge, 'from' | 'to'>[]): Map<string, { in: number; out: number }> {
  const seen = new Set<string>();
  const out = new Map<string, { in: number; out: number }>();
  const get = (id: string) => {
    let d = out.get(id);
    if (!d) out.set(id, (d = { in: 0, out: 0 }));
    return d;
  };
  for (const e of edges) {
    const key = edgeKey(e);
    if (e.from === e.to || seen.has(key)) continue;
    seen.add(key);
    get(e.from).out += 1;
    get(e.to).in += 1;
  }
  return out;
}

export interface Box {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Nodes to fit when the whole level does not fit in `view` (flow units, i.e. the pane
 * size divided by the zoom we want): the window of that size that holds the most
 * connected nodes (score = sum of `1 + weight` of the boxes fully inside). Windows are
 * tried with their top-left corner at each box's corner. `null` when every box fits.
 */
export function readableWindow(
  boxes: readonly Box[],
  weights: ReadonlyMap<string, number>,
  view: { width: number; height: number },
): string[] | null {
  if (boxes.length === 0) return null;
  const minX = Math.min(...boxes.map((b) => b.x));
  const minY = Math.min(...boxes.map((b) => b.y));
  const maxX = Math.max(...boxes.map((b) => b.x + b.width));
  const maxY = Math.max(...boxes.map((b) => b.y + b.height));
  if (maxX - minX <= view.width && maxY - minY <= view.height) return null;
  const xs = [...new Set(boxes.map((b) => b.x))].sort((a, b) => a - b);
  const ys = [...new Set(boxes.map((b) => b.y))].sort((a, b) => a - b);
  let best: { score: number; ids: string[] } = { score: -1, ids: [] };
  for (const x of xs) {
    for (const y of ys) {
      const inside = boxes.filter(
        (b) => b.x >= x && b.y >= y && b.x + b.width <= x + view.width && b.y + b.height <= y + view.height,
      );
      const score = inside.reduce((s, b) => s + 1 + (weights.get(b.id) ?? 0), 0);
      if (score > best.score) best = { score, ids: inside.map((b) => b.id) };
    }
  }
  // A view smaller than any box: fit the most connected box alone.
  if (best.ids.length === 0) {
    const top = [...boxes].sort((a, b) => (weights.get(b.id) ?? 0) - (weights.get(a.id) ?? 0))[0]!;
    return [top.id];
  }
  return best.ids.sort();
}

/** The arrow shape setting in the Layout menu. */
export type EdgeShape = 'auto' | 'right' | 'curved';

/** React Flow edge type: `auto` curves only dense levels, where right-angled steps
 * share segments and hide where an arrow goes. */
export function edgeTypeFor(shape: EdgeShape, dense: boolean): 'smoothstep' | 'default' {
  if (shape === 'curved') return 'default';
  if (shape === 'right') return 'smoothstep';
  return dense ? 'default' : 'smoothstep';
}
