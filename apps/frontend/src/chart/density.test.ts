import { describe, expect, it } from 'vitest';
import {
  DENSE_LABEL_MAX,
  bundleEdges,
  bundleLabel,
  degrees,
  isDense,
  neighborhood,
  readableWindow,
  showOutside, edgeTypeFor, capFunctions, readableZoom } from './density.js';
import type { FlowEdge } from '../api/types.js';

const e = (from: string, to: string, extra: Partial<FlowEdge> = {}): FlowEdge => ({ from, to, kind: 'imports', ...extra });

describe('isDense', () => {
  it('is false for small levels and true for many nodes or edges', () => {
    expect(isDense(8, 10)).toBe(false);
    expect(isDense(15, 39)).toBe(false);
    expect(isDense(16, 0)).toBe(true);
    expect(isDense(6, 40)).toBe(true);
  });
});

describe('showOutside', () => {
  it('auto hides stubs only on dense levels; show and hide win', () => {
    expect(showOutside('auto', false)).toBe(true);
    expect(showOutside('auto', true)).toBe(false);
    expect(showOutside('show', true)).toBe(true);
    expect(showOutside('hide', false)).toBe(false);
  });
});

describe('bundleEdges', () => {
  it('merges parallel edges per direction and counts them', () => {
    const out = bundleEdges([
      e('a', 'b', { kind: 'uses', label: null }),
      e('a', 'b', { kind: 'imports', label: 'imports b', inferred: true }),
      e('a', 'b', { kind: 'data-flow', dataType: 'Msg' }),
      e('b', 'a'),
    ]);
    expect(out).toHaveLength(2);
    const ab = out.find((x) => x.from === 'a')!;
    expect(ab.count).toBe(3);
    expect(ab.kind).toBe('imports');
    expect(ab.label).toBe('imports b');
    expect(ab.dataType).toBe('Msg');
    expect(ab.inferred).toBe(false);
    expect(out.find((x) => x.from === 'b')!.count).toBe(1);
  });

  it('keeps first-appearance order', () => {
    expect(bundleEdges([e('c', 'd'), e('a', 'b'), e('c', 'd')]).map((x) => x.from)).toEqual(['c', 'a']);
  });
});

describe('bundleLabel', () => {
  it('adds the count and cuts long text', () => {
    expect(bundleLabel({ count: 1, label: 'x', dataType: null })).toBe('x');
    expect(bundleLabel({ count: 1, label: null, dataType: null })).toBeUndefined();
    expect(bundleLabel({ count: 3, label: 'x', dataType: 'T' })).toBe('T ×3');
    expect(bundleLabel({ count: 2, label: null, dataType: null })).toBe('×2');
    const long = bundleLabel({ count: 1, label: 'a'.repeat(80), dataType: null })!;
    expect(long.length).toBe(DENSE_LABEL_MAX);
    expect(long.endsWith('…')).toBe(true);
  });
});

describe('neighborhood', () => {
  it('lists direct in and out edges only', () => {
    const n = neighborhood([e('a', 'b'), e('c', 'a'), e('b', 'd'), e('a', 'a')], 'a');
    expect([...n.outgoing]).toEqual(['b']);
    expect([...n.incoming]).toEqual(['c']);
    expect([...n.nodes].sort()).toEqual(['a', 'b', 'c']);
    expect([...n.edges].sort()).toEqual(['a→b', 'c→a']);
  });
});

describe('degrees', () => {
  it('counts each pair once per direction', () => {
    const d = degrees([e('a', 'b'), e('a', 'b', { kind: 'calls' }), e('c', 'b'), e('b', 'a')]);
    expect(d.get('a')).toEqual({ in: 1, out: 1 });
    expect(d.get('b')).toEqual({ in: 2, out: 1 });
    expect(d.get('c')).toEqual({ in: 0, out: 1 });
  });
});

describe('readableWindow', () => {
  const box = (id: string, x: number, y: number) => ({ id, x, y, width: 100, height: 50 });

  it('is null when everything fits', () => {
    expect(readableWindow([box('a', 0, 0), box('b', 200, 100)], new Map(), { width: 400, height: 200 })).toBeNull();
    expect(readableWindow([], new Map(), { width: 1, height: 1 })).toBeNull();
  });

  it('picks the window with the most connected nodes', () => {
    const boxes = [box('lonely', 0, 0), box('hub', 1000, 0), box('peer', 1150, 0), box('far', 3000, 0)];
    const weights = new Map([
      ['hub', 10],
      ['peer', 2],
      ['lonely', 0],
      ['far', 1],
    ]);
    expect(readableWindow(boxes, weights, { width: 300, height: 100 })).toEqual(['hub', 'peer']);
  });

  it('falls back to the most connected box when the view is smaller than a box', () => {
    const weights = new Map([
      ['a', 1],
      ['b', 5],
    ]);
    expect(readableWindow([box('a', 0, 0), box('b', 500, 0)], weights, { width: 10, height: 10 })).toEqual(['b']);
  });
});

describe('edgeTypeFor', () => {
  it('auto curves only dense levels', () => {
    expect(edgeTypeFor('auto', false)).toBe('smoothstep');
    expect(edgeTypeFor('auto', true)).toBe('default');
  });
  it('right and curved apply at every level', () => {
    expect(edgeTypeFor('right', true)).toBe('smoothstep');
    expect(edgeTypeFor('curved', false)).toBe('default');
  });
});

describe('capFunctions', () => {
  it('keeps code before config when the cap applies', () => {
    const nodes = [{ id: 'a.json', kind: 'file', folder: 'a.json' }, { id: 'z.ts', kind: 'file', folder: 'z.ts' }];
    expect(capFunctions(nodes, [], 1).map((n) => n.id)).toEqual(['z.ts']);
  });

  it('keeps entry points, then the most connected', () => {
    const nodes = [{ id: 'a' }, { id: 'b', entry: true }, { id: 'c' }];
    const edges = [{ from: 'c', to: 'a' }, { from: 'c', to: 'x' }];
    expect(capFunctions(nodes, edges, 2).map((n) => n.id)).toEqual(['b', 'c']);
  });

  it('keeps titles at the readable size', () => {
    expect(readableZoom(15) * 15).toBeCloseTo(11);
  });
});
