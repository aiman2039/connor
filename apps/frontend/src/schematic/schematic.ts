import type { CheckClaim, FlowEdge, SpecView } from '../api/types.js';
import { visibleOwner } from '../chart/chartView.js';
import { OVERLAY_STYLE, type OverlayEdge } from '../chart/claims.js';
import { hasLayers, layerIndex, type LayerModel } from '../layers/layers.js';

/** A card of the schematic: its node id and folder. */
export interface SchematicNode {
  id: string;
  folder: string;
}

/** A claim edge of the schematic. */
export interface SchematicEdge extends OverlayEdge {
  /** A proven `uses` one band down, in the allowed direction: drawn thin and grey (the
   *  arrow budget). Skips over a band and every finding are drawn in full. */
  adjacent: boolean;
  /** The code edges behind the claim, folded into it: `12 data-flow · 1 dependency`. */
  evidence: string;
}

/** The components chart drawn from the rules: bands, order and edges. */
export interface Schematic {
  /** Band per node id (0 = top): the spec layer, else the rank in the declared `uses`. */
  bands: Map<string, number>;
  /** ELK partitions: the bands when there is more than one band, else none (a level
   *  with no links keeps its reading grid). */
  partitions: Map<string, number> | null;
  /** Node ids by band, then tag, then folder: the ELK model order. */
  order: string[];
  edges: SchematicEdge[];
  /** The edges between node ids: what ELK lays out (code edges play no part). */
  links: { from: string; to: string; kind: string }[];
  /** Where the bands come from. */
  source: 'layers' | 'uses';
  /** Card face per folder: `service · uses 6 · never 3`. */
  faces: Map<string, string>;
}

export interface SchematicInput {
  nodes: readonly SchematicNode[];
  /** The check overlay of the visible folders (`claimsOverlay`). */
  overlay: readonly OverlayEdge[];
  claims: readonly CheckClaim[];
  specs: readonly Pick<SpecView, 'component' | 'tags'>[];
  layers: LayerModel;
  /** The visible code edges (node ids); folded into the claim edges as evidence. */
  code: readonly Pick<FlowEdge, 'from' | 'to' | 'kind'>[];
}

const pairKey = (from: string, to: string) => `${from}→${to}`;

/** Strongly connected parts of a graph (Tarjan): a cycle shares one band. */
function components(nodes: readonly string[], next: ReadonlyMap<string, readonly string[]>): Map<string, number> {
  const index = new Map<string, number>();
  const low = new Map<string, number>();
  const part = new Map<string, number>();
  const stack: string[] = [];
  let counter = 0;
  let parts = 0;
  const visit = (v: string) => {
    index.set(v, counter);
    low.set(v, counter);
    counter += 1;
    stack.push(v);
    for (const w of next.get(v) ?? []) {
      if (!index.has(w)) {
        visit(w);
        low.set(v, Math.min(low.get(v)!, low.get(w)!));
      } else if (!part.has(w)) low.set(v, Math.min(low.get(v)!, index.get(w)!));
    }
    if (low.get(v) !== index.get(v)) return;
    let w: string;
    do {
      w = stack.pop()!;
      part.set(w, parts);
    } while (w !== v);
    parts += 1;
  };
  for (const v of nodes) if (!index.has(v)) visit(v);
  return part;
}

/** Band per folder from the declared `uses` alone: the longest path from a card that no
 *  card uses (0 = top). Members of a cycle share a band. */
export function usesRanks(folders: readonly string[], uses: readonly { from: string; to: string }[]): Map<string, number> {
  const sorted = [...new Set(folders)].sort();
  const next = new Map<string, string[]>(sorted.map((f) => [f, []]));
  for (const u of uses) {
    const from = visibleOwner(u.from, sorted);
    const to = visibleOwner(u.to, sorted);
    if (from && to && from !== to && !next.get(from)!.includes(to)) next.get(from)!.push(to);
  }
  for (const list of next.values()) list.sort();
  const part = components(sorted, next);
  // Tarjan numbers the parts in reverse topological order: callees first.
  const order = [...new Set(part.values())].sort((a, b) => b - a);
  const rank = new Map<number, number>(order.map((p) => [p, 0]));
  for (const p of order) {
    for (const f of sorted.filter((x) => part.get(x) === p)) {
      for (const to of next.get(f)!) {
        const q = part.get(to)!;
        if (q !== p) rank.set(q, Math.max(rank.get(q)!, rank.get(p)! + 1));
      }
    }
  }
  return new Map(sorted.map((f) => [f, rank.get(part.get(f)!)!]));
}

/** The first tag of a folder (its own, else inherited); `''` for none. */
function tagOf(folder: string, specs: SchematicInput['specs']): string {
  const tagged = specs.filter((s) => (s.tags ?? []).length > 0);
  const owner = visibleOwner(folder, tagged.map((s) => s.component));
  const tags = tagged.find((s) => s.component === owner)?.tags ?? [];
  return tags.map((t) => t.name).sort()[0] ?? '';
}

/** `12 data-flow · 1 dependency` per visible folder pair. */
function evidenceByPair(code: SchematicInput['code'], folderOf: ReadonlyMap<string, string>): Map<string, string> {
  const counts = new Map<string, Map<string, number>>();
  for (const e of code) {
    const kind = e.kind ?? 'edge';
    if (kind === 'contains' || kind === 'uses') continue;
    const from = folderOf.get(e.from);
    const to = folderOf.get(e.to);
    if (!from || !to) continue;
    const kinds = counts.get(pairKey(from, to)) ?? new Map<string, number>();
    kinds.set(kind, (kinds.get(kind) ?? 0) + 1);
    counts.set(pairKey(from, to), kinds);
  }
  return new Map(
    [...counts].map(([key, kinds]) => [
      key,
      [...kinds]
        .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
        .map(([kind, n]) => `${n} ${kind}`)
        .join(' · '),
    ]),
  );
}

/** `service · tag · uses 6 · never 3` of each folder's own spec. */
function cardFaces(folders: readonly string[], input: SchematicInput, known: boolean): Map<string, string> {
  return new Map(
    folders.map((f) => {
      const at = known ? layerIndex(input.layers, f) : null;
      const own = input.claims.filter((c) => c.component === f);
      const uses = own.filter((c) => c.kind === 'uses').length;
      const never = own.filter((c) => c.kind === 'never').length;
      const tag = tagOf(f, input.specs);
      const parts = [at === null ? '' : input.layers.order[at]!, tag, uses ? `uses ${uses}` : '', never ? `never ${never}` : ''];
      return [f, parts.filter(Boolean).join(' · ')];
    }),
  );
}

/** The schematic of the visible cards. Pure: the same graph and check give the same
 *  bands, order and edges, whatever the input order. */
export function schematicView(input: SchematicInput): Schematic {
  const nodes = [...input.nodes].sort((a, b) => a.id.localeCompare(b.id));
  const folders = [...new Set(nodes.map((n) => n.folder))].sort();
  const known = hasLayers(input.layers);
  const ranks = known
    ? new Map(folders.map((f) => [f, layerIndex(input.layers, f) ?? input.layers.order.length]))
    : usesRanks(folders, input.claims.filter((c) => c.kind === 'uses'));
  const bandOf = (folder: string) => ranks.get(folder) ?? 0;
  const bands = new Map(nodes.map((n) => [n.id, bandOf(n.folder)]));
  const tags = new Map(folders.map((f) => [f, tagOf(f, input.specs)]));
  const order = [...nodes]
    .sort(
      (a, b) =>
        bandOf(a.folder) - bandOf(b.folder) ||
        (tags.get(a.folder) || '￿').localeCompare(tags.get(b.folder) || '￿') ||
        a.folder.localeCompare(b.folder) ||
        a.id.localeCompare(b.id),
    )
    .map((n) => n.id);
  const evidence = evidenceByPair(input.code, new Map(nodes.map((n) => [n.id, n.folder])));
  const edges = [...input.overlay]
    .sort((a, b) => a.from.localeCompare(b.from) || a.to.localeCompare(b.to))
    .map((o) => ({
      ...o,
      adjacent: o.status === 'ok' && bandOf(o.to) - bandOf(o.from) === 1,
      evidence: evidence.get(pairKey(o.from, o.to)) ?? '',
    }));
  const folderOf = new Map(nodes.map((n) => [n.id, n.folder]));
  // The first card of a folder in model order.
  const idOf = new Map(order.map((id) => [folderOf.get(id)!, id] as const).reverse());
  const links = edges.flatMap((e) => {
    const from = idOf.get(e.from);
    const to = idOf.get(e.to);
    return from && to ? [{ from, to, kind: 'uses' }] : [];
  });
  return {
    bands,
    partitions: new Set(bands.values()).size > 1 ? bands : null,
    order,
    edges,
    links,
    source: known ? 'layers' : 'uses',
    faces: cardFaces(folders, input, known),
  };
}

/** The schematic edges drawn, the `from→to` pairs of the hidden adjacent ones, and how
 *  many adjacent edges there are. */
export function shownEdges(
  view: Schematic | null,
  adjacentOn: boolean,
): { edges: SchematicEdge[] | null; quiet: Set<string>; adjacent: number } {
  if (!view) return { edges: null, quiet: new Set(), adjacent: 0 };
  const adjacent = view.edges.filter((e) => e.adjacent);
  if (adjacentOn) return { edges: view.edges, quiet: new Set(), adjacent: adjacent.length };
  return {
    edges: view.edges.filter((e) => !e.adjacent),
    quiet: new Set(adjacent.map((e) => pairKey(e.from, e.to))),
    adjacent: adjacent.length,
  };
}

/** How a check edge is drawn: its status style; in the schematic, an adjacent proven
 *  edge is thin and grey, and the label carries the folded code evidence. */
export function overlayLook(o: OverlayEdge & Partial<Pick<SchematicEdge, 'adjacent' | 'evidence'>>): {
  color: string;
  width: number;
  dash?: string;
  label: string;
  className: string;
} {
  const style = OVERLAY_STYLE[o.status];
  const head = o.pairs.length > 1 ? `${o.status} ×${o.pairs.length}` : o.status;
  const label = [head, ...o.codes, ...(o.evidence ? [o.evidence] : [])].join(' · ');
  // In the schematic a proven claim keeps its label for hover only.
  const quiet = o.status === 'ok' && o.adjacent !== undefined ? ' overlay-quiet' : '';
  if (o.adjacent) return { color: 'var(--edge-idle)', width: 1, label, className: 'overlay-edge overlay-adjacent overlay-quiet' };
  return { color: style.color, width: style.width, dash: style.dash, label, className: `overlay-edge overlay-${o.status}${quiet}` };
}

/** A dragged card keeps its band: in the schematic the band is a rule, so a drag moves
 *  a card only along its band (x when the chart runs down, y when it runs right). */
export function keepBand(
  next: { x: number; y: number },
  prev: { x: number; y: number } | undefined,
  direction: 'DOWN' | 'RIGHT',
  on: boolean,
): { x: number; y: number } {
  if (!on || !prev) return next;
  return direction === 'DOWN' ? { x: next.x, y: prev.y } : { x: prev.x, y: next.y };
}

/** The pin key suffix of a view: the schematic and the layer view keep their own pins, so
 *  moving a card there does not move it on the code chart. */
export function pinSuffix(schematic: boolean, byLayer: boolean): string {
  if (schematic) return ':schematic';
  return byLayer ? ':layers' : '';
}

/** The band a card dropped at `at` lands in: the band whose cards (the dragged one left
 *  out) sit nearest along the band axis (y when the chart runs down, x when it runs
 *  right). `null` when no other card has a band. */
export function bandAt(
  id: string,
  at: { x: number; y: number },
  positions: ReadonlyMap<string, { x: number; y: number }>,
  bands: ReadonlyMap<string, number>,
  direction: 'DOWN' | 'RIGHT',
): number | null {
  const axis = (p: { x: number; y: number }) => (direction === 'DOWN' ? p.y : p.x);
  const sums = new Map<number, { total: number; n: number }>();
  for (const [other, band] of bands) {
    const p = positions.get(other);
    if (other === id || !p) continue;
    const sum = sums.get(band) ?? { total: 0, n: 0 };
    sums.set(band, { total: sum.total + axis(p), n: sum.n + 1 });
  }
  let best: number | null = null;
  let gap = Infinity;
  for (const [band, { total, n }] of [...sums].sort((a, b) => a[0] - b[0])) {
    const d = Math.abs(total / n - axis(at));
    if (d < gap) [best, gap] = [band, d];
  }
  return best;
}

/** The layer a drop proposes: the layer of the band it lands in, when that differs from
 *  the card's own band and the bands are layers. `null`: the card stays in its band. */
export function droppedLayer(
  view: Pick<Schematic, 'bands' | 'source'> | null,
  layerOrder: readonly string[],
  drop: { id: string; at: { x: number; y: number }; positions: ReadonlyMap<string, { x: number; y: number }>; direction: 'DOWN' | 'RIGHT' },
): string | null {
  if (!view || view.source !== 'layers') return null;
  const band = bandAt(drop.id, drop.at, drop.positions, view.bands, drop.direction);
  if (band === null || band === view.bands.get(drop.id)) return null;
  return layerOrder[band] ?? null;
}
