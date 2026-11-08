import { describe, expect, it } from 'vitest';
import { denseOptions, layoutWithElk, spacingOptions } from './layout.js';
import type { FlowEdge, FlowNode } from './types.js';

const node = (id: string): FlowNode =>
  ({ id, slug: id, folder: id, title: id, kind: 'fn' }) as FlowNode;
const edge = (from: string, to: string): FlowEdge => ({ from, to, kind: 'call' }) as FlowEdge;

const nodes = ['a', 'b', 'c', 'd', 'e'].map(node);
const edges = [edge('a', 'b'), edge('a', 'c'), edge('b', 'd'), edge('c', 'd'), edge('d', 'e')];

describe('layoutWithElk', () => {
  it('gives the same positions for any input order', async () => {
    const first = await layoutWithElk(nodes, edges);
    const second = await layoutWithElk([...nodes].reverse(), [...edges].reverse());
    expect([...second.entries()].sort()).toEqual([...first.entries()].sort());
  });

  it('keeps saved positions and ignores saved ids not in the graph', async () => {
    const saved = new Map([
      ['b', { x: 999, y: 111 }],
      ['gone', { x: 1, y: 1 }],
    ]);
    const pos = await layoutWithElk(nodes, edges, 'DOWN', saved);
    expect(pos.get('b')).toEqual({ x: 999, y: 111 });
    expect(pos.has('gone')).toBe(false);
    expect(pos.size).toBe(nodes.length);
  });
});

describe('spacingOptions', () => {
  it('scales spacing and merges edges only when wide', () => {
    expect(spacingOptions('normal')['elk.spacing.nodeNode']).toBe('56');
    expect(spacingOptions('compact')['elk.spacing.nodeNode']).toBe('39');
    expect(spacingOptions('wide')['elk.spacing.nodeNode']).toBe('90');
    expect(spacingOptions('wide')['elk.layered.mergeEdges']).toBe('true');
    expect(spacingOptions('normal')['elk.layered.mergeEdges']).toBe('false');
  });

  it('uses measured sizes so tall cards do not overlap', async () => {
    const nodes = [
      { id: 'a', kind: 'folder', title: 'a', folder: 'a' },
      { id: 'b', kind: 'folder', title: 'b', folder: 'b' },
    ] as never[];
    const edges = [{ from: 'a', to: 'b', kind: 'dependency' }] as never[];
    const sizes = new Map([['a', { width: 228, height: 400 }], ['b', { width: 228, height: 100 }]]);
    const pos = await layoutWithElk(nodes, edges, 'DOWN', undefined, { sizes });
    expect(pos.get('b')!.y - pos.get('a')!.y).toBeGreaterThanOrEqual(400);
  });
});

describe('dense layout', () => {
  it('packs dense cards tighter than full cards', async () => {
    const bottom = (pos: Map<string, { x: number; y: number }>) => Math.max(...[...pos.values()].map((p) => p.y));
    const full = await layoutWithElk(nodes, edges);
    const dense = await layoutWithElk(nodes, edges, 'DOWN', undefined, { dense: true });
    expect(bottom(dense)).toBeLessThan(bottom(full));
  });

  it('routes polylines and gives left-right columns more room', () => {
    expect(denseOptions('normal')['elk.edgeRouting']).toBe('POLYLINE');
    const down = Number(denseOptions('normal', 'DOWN')['elk.layered.spacing.nodeNodeBetweenLayers']);
    const right = Number(denseOptions('normal', 'RIGHT')['elk.layered.spacing.nodeNodeBetweenLayers']);
    expect(right).toBeGreaterThan(down);
  });
});
