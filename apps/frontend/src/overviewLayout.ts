import { DENSE_CARD, bundleEdges, readableZoom } from './density.js';
import { edgeKey } from './chartView.js';
import type { Spacing } from './layout.js';
import type { FlowEdge, FlowNode } from './types.js';

export interface Point {
  x: number;
  y: number;
}

export interface FrameBox {
  id: string;
  label: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface OverviewLayout {
  positions: Map<string, Point>;
  /** Edge route by `edgeKey`, from the source card edge to the target card edge. */
  routes: Map<string, Point[]>;
}

/** Card size on the chart grid. `columns` is the most cards in one row. */
export interface GridCard {
  width: number;
  height: number;
  columns: number;
  titlePx: number;
}

export type Direction = 'DOWN' | 'RIGHT';

export interface GridOptions {
  spacing?: Spacing;
  direction?: Direction;
  card?: GridCard;
  /** The drilled folder; empty at the top level. */
  base?: string;
  /** Cards the user moved: each goes to the nearest free slot of its own group. */
  pins?: ReadonlyMap<string, Point>;
}

const NAME_CARD: GridCard = { ...DENSE_CARD, columns: 4, titlePx: 15 };
const FULL_CARD: GridCard = { width: 228, height: 124, columns: 3, titlePx: 13 };
const FRAME = { top: 44, side: 20, bottom: 20 };
const GAP = { column: 56, row: 64, group: 76 };
/** Gap between two tracks in one gutter, when the gutter has room. */
const TRACK = 8;
const OUTSIDE = 'outside';

export function gridCard(detail: 'auto' | 'full' | 'names'): GridCard {
  return detail === 'full' ? FULL_CARD : NAME_CARD;
}

/** Most cards side by side that stay readable in `span` px of chart. */
export function columnsFor(card: GridCard, span: number, direction: Direction = 'DOWN'): number {
  const main = direction === 'DOWN' ? card.width : card.height;
  const room = (span * 0.94) / readableZoom(card.titlePx) - FRAME.side * 2;
  return Math.max(1, Math.min(card.columns, Math.floor((room + GAP.column) / (main + GAP.column))));
}

/** The frame a card belongs to: its folder below `base`. Direct children share one. */
export function groupOf(folder: string, base = ''): string {
  if (base && folder !== base && !folder.startsWith(`${base}/`)) return OUTSIDE;
  const rel = base ? folder.slice(base.length).replace(/^\//, '') : folder;
  if (rel === '' || rel === '.') return '.';
  const parts = rel.split('/');
  return parts.length > 1 ? parts[0]! : '.';
}

interface Cell {
  id: string;
  group: string;
  col: number;
  row: number;
  x: number;
  y: number;
}

/** Groups in reading order: the groups that depend on others first. */
function orderGroups(groups: readonly string[], groupById: ReadonlyMap<string, string>, edges: readonly FlowEdge[]): string[] {
  const score = new Map(groups.map((g) => [g, 0]));
  for (const e of edges) {
    const from = groupById.get(e.from)!;
    const to = groupById.get(e.to)!;
    if (from === to) continue;
    score.set(from, score.get(from)! + 1);
    score.set(to, score.get(to)! - 1);
  }
  return [...groups].sort((a, b) => score.get(b)! - score.get(a)! || a.localeCompare(b));
}

/** Orders each group by the mean column of its neighbors in other groups (two passes). */
function orderMembers(
  order: readonly string[],
  members: Map<string, string[]>,
  groupById: ReadonlyMap<string, string>,
  edges: readonly FlowEdge[],
): void {
  const slot = new Map<string, number>();
  const remember = () => {
    for (const g of order) members.get(g)!.forEach((id, i) => slot.set(id, i));
  };
  remember();
  for (const pass of [order, [...order].reverse()]) {
    for (const g of pass) {
      const mean = new Map<string, number>();
      for (const id of members.get(g)!) {
        const others = edges.flatMap((e) => {
          const other = e.from === id ? e.to : e.to === id ? e.from : null;
          return other !== null && groupById.get(other) !== g ? [slot.get(other)!] : [];
        });
        mean.set(id, others.length ? others.reduce((a, b) => a + b, 0) / others.length : slot.get(id)!);
      }
      members.get(g)!.sort((a, b) => mean.get(a)! - mean.get(b)! || a.localeCompare(b));
      remember();
    }
  }
  // Linked cards of one group sit side by side, so their arrow is short and straight.
  for (const g of order) {
    const list = members.get(g)!;
    const moved = new Set<string>();
    for (const e of edges) {
      if (groupById.get(e.from) !== g || groupById.get(e.to) !== g || moved.has(e.from) || moved.has(e.to)) continue;
      const to = list.indexOf(e.to);
      const from = list.indexOf(e.from);
      if (Math.abs(to - from) === 1) continue;
      // A card already beside one of its links stays there.
      const linked = (x: string, y: string | undefined) => edges.some((l) => (l.from === x && l.to === y) || (l.from === y && l.to === x));
      if (linked(e.to, list[to - 1]) || linked(e.to, list[to + 1])) continue;
      list.splice(to, 1);
      list.splice(list.indexOf(e.from) + 1, 0, e.to);
      moved.add(e.from).add(e.to);
    }
  }
}

type Side = 'top' | 'bottom' | 'left' | 'right';

interface Plan {
  key: string;
  from: Cell;
  to: Cell;
  exit: Side;
  enter: Side;
  /** Horizontal gutters (a gutter `r` is below row `r`; -1 is above the first row). */
  firstGutter: number | null;
  lastGutter: number | null;
  /** Vertical gutter (`c` is left of column `c`), for spans of more than one row. */
  column: number | null;
}

function planRoute(key: string, from: Cell, to: Cell): Plan {
  const base = { key, from, to, firstGutter: null, lastGutter: null, column: null };
  const rows = to.row - from.row;
  if (rows === 0 && Math.abs(to.col - from.col) === 1) {
    return { ...base, exit: to.col > from.col ? 'right' : 'left', enter: to.col > from.col ? 'left' : 'right' };
  }
  if (rows === 0) return { ...base, exit: 'top', enter: 'top', firstGutter: from.row - 1, lastGutter: from.row - 1 };
  if (rows === 1) return { ...base, exit: 'bottom', enter: 'top', firstGutter: from.row, lastGutter: from.row };
  if (rows === -1) return { ...base, exit: 'top', enter: 'bottom', firstGutter: to.row, lastGutter: to.row };
  const column = Math.abs(from.col - to.col) <= Math.abs(from.col - (to.col + 1)) ? to.col : to.col + 1;
  return rows > 0
    ? { ...base, exit: 'bottom', enter: 'top', firstGutter: from.row, lastGutter: to.row - 1, column }
    : { ...base, exit: 'top', enter: 'bottom', firstGutter: from.row - 1, lastGutter: to.row, column };
}

/**
 * Grid layout for every chart level: one block per folder, every edge drawn in the gaps
 * between cards, so no edge crosses a card. Deterministic for the same input.
 */
export function layoutOverview(nodes: readonly FlowNode[], edges: readonly FlowEdge[], options: GridOptions = {}): OverviewLayout {
  const { spacing = 'normal', direction = 'DOWN', card = NAME_CARD, base = '', pins = new Map<string, Point>() } = options;
  const across = direction === 'RIGHT';
  const W = across ? card.height : card.width;
  const H = across ? card.width : card.height;
  const k = spacing === 'compact' ? 0.75 : spacing === 'wide' ? 1.4 : 1;
  const colGap = Math.round(GAP.column * k);
  const rowGap = Math.round(GAP.row * k);
  const groupById = new Map(nodes.map((n) => [n.id, groupOf(n.folder, base)]));
  const links = bundleEdges(edges.filter((e) => e.kind !== 'contains' && e.from !== e.to && groupById.has(e.from) && groupById.has(e.to)));

  const members = new Map<string, string[]>();
  for (const n of [...nodes].sort((a, b) => a.id.localeCompare(b.id))) {
    const g = groupById.get(n.id)!;
    members.set(g, [...(members.get(g) ?? []), n.id]);
  }
  const order = orderGroups([...members.keys()], groupById, links);
  orderMembers(order, members, groupById, links);

  const cells = new Map<string, Cell>();
  const rowBottom: number[] = [];
  const rowTop: number[] = [];
  const columnX = (c: number) => FRAME.side + c * (W + colGap);
  let y = 0;
  let row = 0;
  order.forEach((g) => {
    const ids = members.get(g)!;
    y += FRAME.top;
    const slots: Omit<Cell, 'id'>[] = [];
    for (let i = 0; i < ids.length; i += card.columns) {
      for (let col = 0; col < Math.min(card.columns, ids.length - i); col++) slots.push({ group: g, col, row, x: columnX(col), y });
      rowTop[row] = y;
      rowBottom[row] = y + H;
      y += H;
      row += 1;
      if (i + card.columns < ids.length) y += rowGap;
    }
    const free = [...slots];
    const take = (at: number, id: string) => cells.set(id, { ...free.splice(at, 1)[0]!, id });
    for (const id of ids.filter((m) => pins.has(m)).sort()) {
      const pin = pins.get(id)!;
      const target = across ? { x: pin.y, y: pin.x } : pin;
      const dist = (s: Omit<Cell, 'id'>) => Math.hypot(s.x - target.x, s.y - target.y);
      take(free.reduce((best, s, i) => (dist(s) < dist(free[best]!) ? i : best), 0), id);
    }
    for (const id of ids.filter((m) => !pins.has(m))) take(0, id);
    y += FRAME.bottom + Math.round(GAP.group * k);
  });

  const plans = links.map((e) => planRoute(edgeKey(e), cells.get(e.from)!, cells.get(e.to)!));

  // Ports: one for the outgoing trunk of a side, one for each incoming edge.
  const ports = new Map<string, { other: number; ref: string }[]>();
  const addPort = (id: string, side: Side, other: number, ref: string) => {
    const key = `${id}:${side}`;
    const list = ports.get(key) ?? [];
    if (!list.some((p) => p.ref === ref)) list.push({ other, ref });
    ports.set(key, list);
  };
  for (const p of plans) {
    addPort(p.from.id, p.exit, p.to.x, 'trunk');
    addPort(p.to.id, p.enter, p.from.x, p.key);
  }
  const portX = (cell: Cell, side: 'top' | 'bottom', ref: string) => {
    const list = [...ports.get(`${cell.id}:${side}`)!].sort((a, b) => a.other - b.other || a.ref.localeCompare(b.ref));
    return cell.x + (W * (list.findIndex((p) => p.ref === ref) + 1)) / (list.length + 1);
  };
  const trunkUse = new Map<string, number>();
  for (const p of plans) trunkUse.set(`${p.from.id}:${p.exit}`, (trunkUse.get(`${p.from.id}:${p.exit}`) ?? 0) + 1);

  // Tracks: edges from one source share a track, so they read as one trunk.
  const rowTracks = new Map<number, string[]>();
  const columnTracks = new Map<number, string[]>();
  const useTrack = (tracks: Map<number, string[]>, gutter: number, owner: string) => {
    const list = tracks.get(gutter) ?? [];
    if (!list.includes(owner)) list.push(owner);
    tracks.set(gutter, list);
  };
  for (const p of plans) {
    if (p.firstGutter !== null) useTrack(rowTracks, p.firstGutter, p.from.id);
    if (p.lastGutter !== null) useTrack(rowTracks, p.lastGutter, p.column === null ? p.from.id : p.key);
    if (p.column !== null) useTrack(columnTracks, p.column, p.key);
  }
  for (const list of [...rowTracks.values(), ...columnTracks.values()]) list.sort();

  const groupChangesBelow = (gutter: number) => {
    const here = [...cells.values()].find((c) => c.row === gutter)?.group;
    const next = [...cells.values()].find((c) => c.row === gutter + 1)?.group;
    return here !== next;
  };
  const trackAt = (center: number, room: number, index: number, count: number) =>
    center + (index - (count - 1) / 2) * Math.min(TRACK, room / Math.max(count, 1));
  const rowTrackY = (gutter: number, owner: string) => {
    const list = rowTracks.get(gutter)!;
    const top = gutter < 0 ? rowTop[0]! - FRAME.top + 22 : rowBottom[gutter]! + 8;
    const belowLabel = gutter + 1 < rowTop.length && groupChangesBelow(gutter) ? 30 : 8;
    const bottom = gutter + 1 < rowTop.length ? rowTop[gutter + 1]! - belowLabel : top + 28;
    return trackAt((top + bottom) / 2, Math.max(bottom - top, 8), list.indexOf(owner), list.length);
  };
  const columnTrackX = (column: number, key: string) => {
    const list = columnTracks.get(column)!;
    const center = columnX(column) - colGap / 2;
    return trackAt(center, colGap - 12, list.indexOf(key), list.length);
  };

  const routes = new Map<string, Point[]>();
  for (const p of plans) {
    if (p.firstGutter === null) {
      const cy = (c: Cell) => c.y + H / 2;
      routes.set(p.key, [
        { x: p.exit === 'right' ? p.from.x + W : p.from.x, y: cy(p.from) },
        { x: p.enter === 'left' ? p.to.x : p.to.x + W, y: cy(p.to) },
      ]);
      continue;
    }
    let sx = portX(p.from, p.exit as 'top' | 'bottom', 'trunk');
    let tx = portX(p.to, p.enter as 'top' | 'bottom', p.key);
    const sy = p.exit === 'bottom' ? p.from.y + H : p.from.y;
    const ty = p.enter === 'bottom' ? p.to.y + H : p.to.y;
    // One card straight above another: a single straight line when a side is free to move.
    if (p.column === null && p.from.col === p.to.col && p.from.row !== p.to.row) {
      if (ports.get(`${p.to.id}:${p.enter}`)!.length === 1) tx = sx;
      else if (ports.get(`${p.from.id}:${p.exit}`)!.length === 1 && trunkUse.get(`${p.from.id}:${p.exit}`) === 1) sx = tx;
    }
    if (p.column === null && sx === tx) {
      routes.set(p.key, [{ x: sx, y: sy }, { x: tx, y: ty }]);
      continue;
    }
    const y1 = rowTrackY(p.firstGutter, p.from.id);
    if (p.column === null) {
      routes.set(p.key, [{ x: sx, y: sy }, { x: sx, y: y1 }, { x: tx, y: y1 }, { x: tx, y: ty }]);
      continue;
    }
    const y2 = rowTrackY(p.lastGutter!, p.key);
    const vx = columnTrackX(p.column, p.key);
    routes.set(p.key, [{ x: sx, y: sy }, { x: sx, y: y1 }, { x: vx, y: y1 }, { x: vx, y: y2 }, { x: tx, y: y2 }, { x: tx, y: ty }]);
  }
  const flip = (p: Point): Point => (across ? { x: p.y, y: p.x } : p);
  return {
    positions: new Map([...cells].map(([id, c]) => [id, flip({ x: c.x, y: c.y })])),
    routes: new Map([...routes].map(([key, points]) => [key, points.map(flip)])),
  };
}

/** One frame per folder group, all the same size across the groups; none for a single group. */
export function frameBoxes(
  items: readonly { folder: string; x: number; y: number }[],
  { card = NAME_CARD, base = '', direction = 'DOWN' }: Pick<GridOptions, 'card' | 'base' | 'direction'> = {},
): FrameBox[] {
  const boxes = new Map<string, { minX: number; minY: number; maxX: number; maxY: number }>();
  for (const { folder, x, y } of items) {
    const g = groupOf(folder, base);
    const b = boxes.get(g);
    boxes.set(g, {
      minX: Math.min(b?.minX ?? x, x),
      minY: Math.min(b?.minY ?? y, y),
      maxX: Math.max(b?.maxX ?? x, x + card.width),
      maxY: Math.max(b?.maxY ?? y, y + card.height),
    });
  }
  if (boxes.size < 2) return [];
  const all = [...boxes.values()];
  const left = Math.min(...all.map((b) => b.minX));
  const right = Math.max(...all.map((b) => b.maxX));
  const top = Math.min(...all.map((b) => b.minY));
  const bottom = Math.max(...all.map((b) => b.maxY));
  const leaf = base.split('/').pop();
  return [...boxes].map(([g, b]) => {
    const [minX, maxX] = direction === 'DOWN' ? [left, right] : [b.minX, b.maxX];
    const [minY, maxY] = direction === 'DOWN' ? [b.minY, b.maxY] : [top, bottom];
    return {
      id: `frame:${g}`,
      label: g === OUTSIDE ? 'outside' : g === '.' ? (leaf ? `${leaf}/` : 'repo root') : `${g}/`,
      x: minX - FRAME.side,
      y: minY - FRAME.top,
      width: maxX - minX + FRAME.side * 2,
      height: maxY - minY + FRAME.top + FRAME.bottom,
    };
  });
}

/** SVG path through `points` with rounded corners. */
export function roundedPath(points: readonly Point[], radius = 8): string {
  const first = points[0];
  if (!first) return '';
  let d = `M ${first.x} ${first.y}`;
  for (let i = 1; i < points.length - 1; i++) {
    const [a, b, c] = [points[i - 1]!, points[i]!, points[i + 1]!];
    const inLen = Math.hypot(b.x - a.x, b.y - a.y);
    const outLen = Math.hypot(c.x - b.x, c.y - b.y);
    const r = Math.min(radius, inLen / 2, outLen / 2);
    if (r === 0) continue;
    const p1 = { x: b.x - ((b.x - a.x) / inLen) * r, y: b.y - ((b.y - a.y) / inLen) * r };
    const p2 = { x: b.x + ((c.x - b.x) / outLen) * r, y: b.y + ((c.y - b.y) / outLen) * r };
    d += ` L ${p1.x} ${p1.y} Q ${b.x} ${b.y} ${p2.x} ${p2.y}`;
  }
  const last = points[points.length - 1]!;
  return `${d} L ${last.x} ${last.y}`;
}

/** The point halfway along `points`, for the edge label. */
export function routeMidpoint(points: readonly Point[]): Point {
  const lengths = points.slice(1).map((p, i) => Math.hypot(p.x - points[i]!.x, p.y - points[i]!.y));
  let left = lengths.reduce((a, b) => a + b, 0) / 2;
  for (let i = 0; i < lengths.length; i++) {
    const len = lengths[i]!;
    if (left <= len && len > 0) {
      const [a, b] = [points[i]!, points[i + 1]!];
      return { x: a.x + ((b.x - a.x) * left) / len, y: a.y + ((b.y - a.y) * left) / len };
    }
    left -= len;
  }
  return points[0] ?? { x: 0, y: 0 };
}

const PINS_KEY = 'connor.overviewPositions';

/** Cards the user moved on the chart. Kept apart from older saved positions, which
 *  belong to the previous layout. */
export function loadOverviewPins(): Map<string, Point> {
  try {
    return new Map(Object.entries(JSON.parse(window.localStorage.getItem(PINS_KEY) ?? '{}') as Record<string, Point>));
  } catch {
    return new Map();
  }
}

export function saveOverviewPin(id: string, point: Point): void {
  try {
    window.localStorage.setItem(PINS_KEY, JSON.stringify(Object.fromEntries(loadOverviewPins().set(id, point))));
  } catch {
    // Not remembered in private mode.
  }
}

export function clearOverviewPins(): void {
  try {
    window.localStorage.removeItem(PINS_KEY);
  } catch {
    // Not remembered in private mode.
  }
}
