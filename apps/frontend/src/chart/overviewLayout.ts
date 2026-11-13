import { readableZoom } from './density.js';
import { readStored, removeStored, writeStored } from '../ui/safeStorage.js';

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
  /** True when ELK kept each folder together, so frames can be drawn. */
  grouped: boolean;
}

/** Card size on the chart grid. `columns` is the most cards in one row. */
export interface GridCard {
  width: number;
  height: number;
  columns: number;
  titlePx: number;
}

export type Direction = 'DOWN' | 'RIGHT';

const NAME_CARD: GridCard = { width: 176, height: 52, columns: 4, titlePx: 15 };
const COMPACT_CARD: GridCard = { width: 140, height: 44, columns: 4, titlePx: 15 };
/** A component card: name, purpose (up to two lines), status and coverage (the chart mockup, #655). */
const COMPONENT_CARD: GridCard = { width: 280, height: 108, columns: 4, titlePx: 15 };
/** The same on a crowded level: name and status. */
const COMPONENT_COMPACT: GridCard = { width: 168, height: 58, columns: 4, titlePx: 15 };
const FULL_CARD: GridCard = { width: 228, height: 124, columns: 3, titlePx: 13 };
/** From this many cards a level uses the compact card, so whole levels fit. */
const COMPACT_FROM = 16;
export const FRAME = { top: 44, side: 20, bottom: 20 };
const COLUMN_GAP = 56;
const OUTSIDE = 'outside';

export function gridCard(detail: 'auto' | 'full' | 'names', count = 0, components = false): GridCard {
  if (detail === 'full') return FULL_CARD;
  if (components && detail === 'auto') return count >= COMPACT_FROM ? COMPONENT_COMPACT : COMPONENT_CARD;
  return count >= COMPACT_FROM ? COMPACT_CARD : NAME_CARD;
}

/** Most cards side by side that stay readable in `span` px of chart. */
export function columnsFor(card: GridCard, span: number, direction: Direction = 'DOWN'): number {
  const main = direction === 'DOWN' ? card.width : card.height;
  const room = (span * 0.94) / readableZoom(card.titlePx) - FRAME.side * 2;
  return Math.max(1, Math.min(card.columns, Math.floor((room + COLUMN_GAP) / (main + COLUMN_GAP))));
}

/** The frame a card belongs to: its folder below `base`. Direct children share one. */
export function groupOf(folder: string, base = ''): string {
  if (base && folder !== base && !folder.startsWith(`${base}/`)) return OUTSIDE;
  const rel = base ? folder.slice(base.length).replace(/^\//, '') : folder;
  if (rel === '' || rel === '.') return '.';
  const parts = rel.split('/');
  return parts.length > 1 ? parts[0]! : '.';
}

/** One frame per folder group, around its cards. */
export function frameBoxes(
  items: readonly { folder: string; x: number; y: number }[],
  { card = NAME_CARD, base = '' }: { card?: GridCard; base?: string } = {},
): FrameBox[] {
  const boxes = new Map<string, { minX: number; minY: number; maxX: number; maxY: number }>();
  for (const { folder, x, y } of items) {
    const g = groupOf(folder, base);
    const b = boxes.get(g);
    boxes.set(g, {
      minX: Math.min(b?.minX ?? x, x),
      minY: Math.min(b?.minY ?? y, y),
      maxX: Math.max(b?.maxX ?? x + card.width, x + card.width),
      maxY: Math.max(b?.maxY ?? y + card.height, y + card.height),
    });
  }
  if (boxes.size < 2) return [];
  const leaf = base.split('/').pop();
  return [...boxes].map(([g, b]) => ({
    id: `frame:${g}`,
    label: g === OUTSIDE ? 'outside' : g === '.' ? (leaf ? `${leaf}/` : 'repo root') : `${g}/`,
    x: b.minX - FRAME.side,
    y: b.minY - FRAME.top,
    width: b.maxX - b.minX + FRAME.side * 2,
    height: b.maxY - b.minY + FRAME.top + FRAME.bottom,
  }));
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

const PINS_KEY = 'connor.overviewPositions.v2';

type PinsByLevel = Record<string, Record<string, Point>>;

function readPins(): PinsByLevel {
  try {
    return JSON.parse(readStored(PINS_KEY) ?? '{}') as PinsByLevel;
  } catch {
    return {};
  }
}

/** Cards the user moved on one level. A position only means something on the level it was
 *  set on: the same card has other neighbours elsewhere. */
export function loadOverviewPins(level: string): Map<string, Point> {
  return new Map(Object.entries(readPins()[level] ?? {}));
}

export function saveOverviewPin(level: string, id: string, point: Point): void {
  const pins = readPins();
  writeStored(PINS_KEY, JSON.stringify({ ...pins, [level]: { ...pins[level], [id]: point } }));
}

export function clearOverviewPins(): void {
  removeStored(PINS_KEY);
}
