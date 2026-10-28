import { describe, expect, it } from 'vitest';
import { layoutWithElk } from './layout.js';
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
