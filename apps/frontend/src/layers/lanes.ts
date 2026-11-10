type Point = { x: number; y: number };

/** One layer lane behind the cards of a band: its name, `L<n>` and how many cards it holds. */
export interface Lane {
  id: string;
  /** Band index, 0 = top. */
  index: number;
  /** The layer's name as the root spec writes it; `''` for cards with no layer. */
  name: string;
  count: number;
  x: number;
  y: number;
  width: number;
  height: number;
  /** The first lane draws no line before it. */
  first: boolean;
}

/** Room for the lane label beside (chart runs down) or above (chart runs right) the cards. */
export const LANE_LABEL = { side: 148, top: 44 };
const PAD = 24;

/** `INTERFACE` and `L1 · 2` of a lane; a lane of cards with no layer has no `L<n>`. */
export function laneLabel(lane: Pick<Lane, 'name' | 'index' | 'count'>): { name: string; detail: string } {
  if (!lane.name) return { name: 'NO LAYER', detail: `${lane.count}` };
  return { name: lane.name.toUpperCase(), detail: `L${lane.index + 1} · ${lane.count}` };
}

/** The lanes of a chart laid out by layer: one box per band that holds a card, from the
 *  middle of the gap before it to the middle of the gap after it. `bands` is the band per
 *  card id, `order` the layer names top to bottom. Empty when two bands overlap along the
 *  band axis (cards moved by hand), so a lane never claims a card of another layer. */
export function laneBoxes(
  bands: ReadonlyMap<string, number>,
  positions: ReadonlyMap<string, Point>,
  card: { width: number; height: number },
  order: readonly string[],
  direction: 'DOWN' | 'RIGHT',
): Lane[] {
  const down = direction === 'DOWN';
  // `main` runs across the bands, `cross` along a band.
  const main = (p: Point) => (down ? p.y : p.x);
  const cross = (p: Point) => (down ? p.x : p.y);
  const mainSize = down ? card.height : card.width;
  const crossSize = down ? card.width : card.height;
  const spans = new Map<number, { min: number; max: number; count: number }>();
  let crossMin = Infinity;
  let crossMax = -Infinity;
  for (const [id, band] of bands) {
    const p = positions.get(id);
    if (!p) continue;
    const s = spans.get(band);
    spans.set(band, { min: Math.min(s?.min ?? Infinity, main(p)), max: Math.max(s?.max ?? -Infinity, main(p) + mainSize), count: (s?.count ?? 0) + 1 });
    crossMin = Math.min(crossMin, cross(p));
    crossMax = Math.max(crossMax, cross(p) + crossSize);
  }
  const sorted = [...spans].sort((a, b) => a[0] - b[0]);
  for (let i = 1; i < sorted.length; i++) if (sorted[i]![1].min < sorted[i - 1]![1].max) return [];
  const label = down ? LANE_LABEL.side : LANE_LABEL.top;
  return sorted.map(([band, span], i) => {
    const prev = sorted[i - 1]?.[1];
    const next = sorted[i + 1]?.[1];
    const start = prev ? (prev.max + span.min) / 2 : span.min - PAD;
    const end = next ? (span.max + next.min) / 2 : span.max + PAD;
    const from = crossMin - label - PAD;
    const size = crossMax + PAD - from;
    return {
      id: `lane:${band}`,
      index: band,
      name: order[band] ?? '',
      count: span.count,
      x: down ? from : start,
      y: down ? start : from,
      width: down ? size : end - start,
      height: down ? end - start : size,
      first: i === 0,
    };
  });
}
