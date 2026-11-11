import { useCallback, useEffect, useRef, useState, type RefObject } from 'react';
import type { ReactFlowInstance } from '@xyflow/react';
import type { FlowEdge, FlowNode } from '../api/types.js';
import { readableWindow, readableZoom } from '../chart/density.js';
import { layoutChart, type Spacing } from '../chart/layout.js';
import { loadOverviewPins, type GridCard, type OverviewLayout } from '../chart/overviewLayout.js';
import { keepBand, type Schematic } from '../schematic/schematic.js';

type Point = { x: number; y: number };

/** The chart pane's size; window and panel resizes re-flow the grid and fit again. */
export function usePaneSize(paneRef: RefObject<HTMLDivElement | null>, overview: boolean, flowInstance: ReactFlowInstance | null, onCommit: () => void) {
  const [paneSize, setPaneSize] = useState({ width: 842, height: 770 });
  useEffect(() => {
    const pane = paneRef.current;
    if (!pane) return;
    let timer = 0;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        const { width, height } = entry.contentRect;
        setPaneSize((prev) => (Math.abs(prev.width - width) < 2 && Math.abs(prev.height - height) < 2 ? prev : { width, height }));
        onCommit();
      }, 150);
    });
    observer.observe(pane);
    return () => {
      window.clearTimeout(timer);
      observer.disconnect();
    };
  }, [overview, flowInstance]);
  return paneSize;
}

/** Card positions from ELK, the routes it drew, and the pins of moved cards. */
export function useLayoutState() {
  const [overviewLayoutData, setOverviewLayoutData] = useState<OverviewLayout | null>(null);
  const [elkPositions, setElkPositions] = useState<Map<string, Point>>(() => new Map());
  const [layoutVersion, setLayoutVersion] = useState(0);
  // Positions the user dragged this session. Kept out of state so a drag does not re-run
  // the layout (and re-fit the view); the next layout run still pins them.
  const draggedRef = useRef(new Map<string, Point>());
  const [savedPositions, setSavedPositions] = useState<Map<string, Point>>(() => new Map());
  const layoutRun = useRef(0);
  return { overviewLayoutData, setOverviewLayoutData, elkPositions, setElkPositions, layoutVersion, setLayoutVersion, draggedRef, savedPositions, setSavedPositions, layoutRun };
}

interface LayoutInputs {
  state: ReturnType<typeof useLayoutState>;
  visibleNodes: FlowNode[];
  visibleEdges: FlowEdge[];
  edges: FlowEdge[];
  visibleIds: Set<string>;
  /** The schematic's own links and order; null outside the schematic. */
  schematic: Pick<Schematic, 'links' | 'order'> | null;
  layoutParts: Map<string, number> | null;
  layoutDir: 'DOWN' | 'RIGHT';
  spacing: Spacing;
  overview: boolean;
  gridColumns: number;
  basePath: string;
  card: GridCard;
  paneSize: { width: number; height: number };
  pinLevel: string;
  notifyError: (e: unknown) => void;
}

/** Runs ELK when the visible chart changes; a newer run wins over one still running. */
export function useElkLayout(i: LayoutInputs) {
  const { setOverviewLayoutData, setElkPositions, setLayoutVersion, layoutRun } = i.state;
  const runElkLayout = useCallback(async () => {
    if (i.visibleNodes.length === 0) return;
    const layoutEdges =
      i.schematic?.links ?? (i.visibleEdges.length > 0 ? i.visibleEdges : i.edges.filter((e) => i.visibleIds.has(e.from) && i.visibleIds.has(e.to)));
    if (!i.overview) return;
    // A newer layout (level change, resize) wins over one still running.
    const run = ++layoutRun.current;
    const laidOut = await layoutChart(i.visibleNodes, layoutEdges, {
      spacing: i.spacing,
      direction: i.layoutDir,
      card: i.card,
      columns: i.gridColumns,
      base: i.basePath,
      pane: i.paneSize,
      isStale: () => run !== layoutRun.current,
      partitions: i.layoutParts ?? undefined,
      order: i.schematic?.order,
    });
    if (run !== layoutRun.current) return;
    const moved = loadOverviewPins(i.pinLevel);
    setOverviewLayoutData(laidOut);
    // In the schematic a pin keeps only the place along the band: the band is a rule
    // (after a layer change the card moves to its new band).
    const pinned = (id: string, p: { x: number; y: number }) => {
      const pin = moved.get(id);
      return pin && i.schematic ? keepBand(pin, p, i.layoutDir, true) : (pin ?? p);
    };
    setElkPositions(new Map([...laidOut.positions].map(([id, p]) => [id, pinned(id, p)])));
    setLayoutVersion((v) => v + 1);
  }, [i.visibleNodes, i.visibleEdges, i.edges, i.visibleIds, i.layoutDir, i.spacing, i.overview, i.gridColumns, i.basePath, i.card, i.paneSize, i.pinLevel, i.layoutParts, i.schematic]);

  useEffect(() => {
    runElkLayout().catch((e) => i.notifyError(e));
  }, [runElkLayout]);

  return runElkLayout;
}

/** Fits the chart after each ELK pass (not after drags) and when a side panel changes. */
export function useFitEffects(fit: RefObject<(duration: number) => void>, flowInstance: ReactFlowInstance | null, layoutVersion: number, panels: unknown[]) {
  useEffect(() => {
    if (!flowInstance || layoutVersion === 0) return;
    const timer = window.setTimeout(() => fit.current(250), 80);
    return () => window.clearTimeout(timer);
  }, [flowInstance, layoutVersion]);

  // The drawer docks beside the canvas, so re-fit the graph when its width changes.
  useEffect(() => {
    if (!flowInstance) return;
    const timer = window.setTimeout(() => fit.current(200), 220);
    return () => window.clearTimeout(timer);
  }, [flowInstance, ...panels]);
}

/** Fits the cards: a readable window around the most linked cards when all do not fit
 *  (the footer then counts the cards off-screen and offers to fit them all). */
export function fitChart(
  flow: ReactFlowInstance | null,
  pane: DOMRect | undefined,
  { ids, positions, card, degrees, duration, dense, all = false }: {
    ids: string[];
    positions: Map<string, Point>;
    card: GridCard;
    degrees: Map<string, { in: number; out: number }>;
    duration: number;
    dense: boolean;
    /** "Fit all": every card on screen, however small. */
    all?: boolean;
  },
) {
  if (!flow) return;
  if (!pane || all) {
    void flow.fitView({ padding: 0.18, maxZoom: 1.15, duration });
    return;
  }
  const boxes = ids.flatMap((id) => {
    const p = positions.get(id);
    return p ? [{ id, ...p, width: card.width, height: card.height }] : [];
  });
  const weights = new Map([...degrees].map(([id, d]) => [id, d.in + d.out]));
  // A dense level may zoom out further, so more of its cards are on screen (#717).
  const minZoom = readableZoom(card.titlePx, dense);
  const view = { width: (pane.width - 72) / minZoom, height: (pane.height - 32) / minZoom };
  const part = readableWindow(boxes, weights, view);
  void flow.fitView({
    // The left inset keeps cards clear of the zoom buttons.
    padding: { top: '16px', right: '16px', bottom: '16px', left: '56px' },
    minZoom,
    maxZoom: 1.15,
    duration,
    ...(part ? { nodes: part.map((id) => ({ id })) } : {}),
  });
}
