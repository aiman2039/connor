import { adoptUserNodes, type InternalNodeBase, type NodeBase } from '@xyflow/system';
import { describe, expect, it, vi } from 'vitest';
import { backdropNode } from './FrameNode.js';
import { clearOverviewPins, columnsFor, frameBoxes, gridCard, groupOf, loadOverviewPins, roundedPath, routeMidpoint, saveOverviewPin } from './overviewLayout.js';

describe('frameBoxes', () => {
  it('draws one frame per top-level folder around its cards', () => {
    const frames = frameBoxes([
      { folder: 'apps/a', x: 20, y: 44 },
      { folder: 'apps/b', x: 300, y: 44 },
      { folder: 'crates/c', x: 20, y: 300 },
    ]);
    expect(frames.map((f) => f.label)).toEqual(['apps/', 'crates/']);
    expect(frames[0]).toMatchObject({ x: 0, y: 0, width: 280 + 176 + 40 });
  });

  it('draws nothing when one folder holds everything', () => {
    expect(frameBoxes([{ folder: 'apps/a', x: 0, y: 0 }])).toEqual([]);
  });

  it('names frames below the drilled path', () => {
    expect(frameBoxes([{ folder: 'a/b/x', x: 0, y: 0 }, { folder: 'a/f', x: 0, y: 200 }], { base: 'a' }).map((f) => f.label)).toEqual(['b/', 'a/']);
  });
});

describe('route geometry', () => {
  it('rounds corners and keeps the ends', () => {
    const d = roundedPath([{ x: 0, y: 0 }, { x: 0, y: 40 }, { x: 40, y: 40 }]);
    expect(d).toBe('M 0 0 L 0 32 Q 0 40 8 40 L 40 40');
  });

  it('finds the halfway point', () => {
    expect(routeMidpoint([{ x: 0, y: 0 }, { x: 0, y: 10 }, { x: 10, y: 10 }])).toEqual({ x: 0, y: 10 });
  });
});

describe('grouping and cards', () => {
  it('groups by the folder below the drilled path', () => {
    expect([groupOf('crates/x/y'), groupOf('.')]).toEqual(['crates', '.']);
    expect(groupOf('apps/cli/src/main.rs', 'apps/cli')).toBe('src');
    expect(groupOf('apps/cli/Cargo.toml', 'apps/cli')).toBe('.');
    expect(groupOf('crates/x', 'apps/cli')).toBe('outside');
  });

  it('bounds a layer by the room in the pane', () => {
    expect(columnsFor(gridCard('auto'), 842)).toBe(4);
    expect(columnsFor(gridCard('auto'), 428)).toBe(2);
    expect(columnsFor(gridCard('full'), 842)).toBe(3);
  });

  it('uses the compact card on dense levels', () => {
    expect(gridCard('auto', 7).height).toBe(52);
    expect(gridCard('auto', 16).height).toBe(44);
    expect(gridCard('full', 30).height).toBe(124);
  });
});

describe('moved cards', () => {
  it('stay on the level they were moved on', () => {
    const store = new Map<string, string>();
    vi.stubGlobal('window', {
      localStorage: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => void store.set(k, v),
        removeItem: (k: string) => void store.delete(k),
      },
    });
    saveOverviewPin('components:', 'a', { x: 1, y: 2 });
    saveOverviewPin('components:apps', 'b', { x: 3, y: 4 });
    expect([...loadOverviewPins('components:').keys()]).toEqual(['a']);
    expect(loadOverviewPins('components:apps').get('b')).toEqual({ x: 3, y: 4 });
    expect(loadOverviewPins('files:apps').size).toBe(0);
    clearOverviewPins();
    expect(loadOverviewPins('components:').size).toBe(0);
    vi.unstubAllGlobals();
  });
});

const lane = (id: string, y: number) => backdropNode({ id, type: 'lane', x: 0, y, width: 1039, height: 280, data: {}, zIndex: -2 });
const card = (id: string) => ({ id, position: { x: 0, y: 0 }, data: {}, measured: { width: 220, height: 92 } });

/** React Flow's own check: a queued `fitView` runs only when this is true. */
function fitCanRun(nodes: NodeBase[]) {
  return adoptUserNodes(nodes, new Map<string, InternalNodeBase>(), new Map()).nodesInitialized;
}

describe('backdropNode', () => {
  it('lets a queued fit run while a backdrop was never on screen, also after a re-render (#763)', () => {
    // The chart renders only the nodes on screen, so a lane below the view is never
    // measured by the DOM; each render also builds new node objects.
    expect(fitCanRun([lane('lane:0', 0), lane('lane:3', 4000), card('a')])).toBe(true);
    expect(fitCanRun([lane('lane:0', 0), lane('lane:3', 4000), card('a')])).toBe(true);
    // Without its size given, the same lane holds every fit until a reload.
    const { measured: _, ...unmeasured } = lane('lane:3', 4000);
    expect(fitCanRun([unmeasured, card('a')])).toBe(false);
  });

  it('is drawn behind the cards and cannot be picked or moved', () => {
    const n = backdropNode({ id: 'f', type: 'frame', x: 1, y: 2, width: 30, height: 40, data: { label: 'apps/' }, zIndex: -1, className: 'cycle-hull' });
    expect(n).toMatchObject({ position: { x: 1, y: 2 }, width: 30, height: 40, measured: { width: 30, height: 40 }, selectable: false, draggable: false, focusable: false, zIndex: -1, className: 'cycle-hull' });
  });
});
