import { describe, expect, it } from 'vitest';
import { DENSE_CARD } from './density.js';
import { layoutBoxes, layoutChart } from './layout.js';
import { edgeKey } from './chartView.js';
import { gridCard, type Point } from './overviewLayout.js';
import type { FlowEdge, FlowNode } from '../api/types.js';

const node = (id: string, folder = id): FlowNode => ({ id, slug: id, folder, title: id, kind: 'folder' }) as FlowNode;
const edge = (from: string, to: string, kind = 'dependency'): FlowEdge => ({ from, to, kind }) as FlowEdge;
const card = { ...DENSE_CARD, columns: 4, titlePx: 15 };
const options = { card, columns: 4 };

const file = (name: string): FlowNode => ({ ...node(`c/${name}`), kind: 'file' }) as FlowNode;

describe('a level with no links', () => {
  const rowsOf = (out: Awaited<ReturnType<typeof layoutChart>>) => {
    const byRow = new Map<number, string[]>();
    for (const [id, p] of out.positions) byRow.set(p.y, [...(byRow.get(p.y) ?? []), id]);
    return [...byRow.entries()].sort((a, b) => a[0] - b[0]).map(([, ids]) => ids);
  };

  it('fills rows from the top, code before config', async () => {
    const out = await layoutChart([file('package.json'), file('c.ts'), file('a.ts'), file('b.ts'), file('d.ts')], [], { card, columns: 3, base: 'c' });
    expect(rowsOf(out)).toEqual([['c/a.ts', 'c/b.ts', 'c/c.ts'], ['c/d.ts', 'c/package.json']]);
  });
});

const NODES = [
  node('backend', 'apps/backend'),
  node('cli', 'apps/cli'),
  node('frontend', 'apps/frontend'),
  node('anthropic', 'crates/anthropic'),
  node('credentials', 'crates/credentials'),
  node('openai', 'crates/openai'),
  node('relay', 'crates/relay'),
];
const EDGES = [
  edge('backend', 'frontend'),
  edge('backend', 'anthropic'),
  edge('backend', 'credentials'),
  edge('backend', 'relay'),
  edge('backend', 'openai'),
  edge('cli', 'backend'),
  edge('frontend', 'cli'),
  edge('anthropic', 'openai'),
  edge('anthropic', 'openai', 'data-flow'),
  edge('credentials', 'cli'),
];

function crossings(positions: Map<string, Point>, routes: Map<string, Point[]>, edges: readonly FlowEdge[], size = card) {
  let hits = 0;
  for (const e of edges) {
    const route = routes.get(edgeKey(e)) ?? [];
    for (let i = 1; i < route.length; i++) {
      const [a, b] = [route[i - 1]!, route[i]!];
      for (const [id, p] of positions) {
        if (id === e.from || id === e.to) continue;
        if (Math.min(a.x, b.x) < p.x + size.width - 1 && Math.max(a.x, b.x) > p.x + 1 && Math.min(a.y, b.y) < p.y + size.height - 1 && Math.max(a.y, b.y) > p.y + 1) hits++;
      }
    }
  }
  return hits;
}

describe('layoutChart', () => {
  it('groups a level with several folders and routes around the cards', async () => {
    const { positions, routes, grouped } = await layoutChart(NODES, EDGES, options);
    expect(grouped).toBe(true);
    expect(positions.size).toBe(7);
    expect(routes.size).toBe(9);
    expect(crossings(positions, routes, EDGES)).toBe(0);
  });

  it('keeps a folder together in one block', async () => {
    const { positions } = await layoutChart(NODES, EDGES, options);
    const appsBottom = Math.max(...['backend', 'cli', 'frontend'].map((id) => positions.get(id)!.y));
    const cratesTop = Math.min(...['anthropic', 'credentials', 'openai', 'relay'].map((id) => positions.get(id)!.y));
    const cratesBottom = Math.max(...['anthropic', 'credentials', 'openai', 'relay'].map((id) => positions.get(id)!.y));
    const appsTop = Math.min(...['backend', 'cli', 'frontend'].map((id) => positions.get(id)!.y));
    expect(appsBottom < cratesTop || cratesBottom < appsTop).toBe(true);
  });

  it('lays a dense level out flat, without crossing cards', async () => {
    const many = Array.from({ length: 18 }, (_, i) => node(`n${i}`, `a/n${i}`)).concat(node('z', 'b/z'));
    const links = many.slice(1).map((n, i) => edge(many[i % 3]!.id, n.id));
    const dense = gridCard('auto', many.length);
    const { positions, routes, grouped } = await layoutChart(many, links, { card: dense, columns: 4 });
    expect(grouped).toBe(false);
    expect(crossings(positions, routes, links, dense)).toBe(0);
  });

  it('merges the edges into a card on a dense level, one lane not one per edge (#717)', async () => {
    const many = Array.from({ length: 17 }, (_, i) => node(`n${i}`, `a/n${i}`)).concat(node('hub', 'a/hub'));
    const links = many.slice(0, -1).map((n) => edge(n.id, 'hub'));
    const dense = gridCard('auto', many.length);
    const { routes } = await layoutChart(many, links, { card: dense, columns: 6 });
    const ends = new Set(links.map((l) => JSON.stringify(routes.get(edgeKey(l))!.at(-1))));
    expect(ends.size).toBe(1);
  });

  it('is deterministic for any input order', async () => {
    const a = await layoutChart(NODES, EDGES, options);
    const b = await layoutChart([...NODES].reverse(), [...EDGES].reverse(), options);
    expect([...b.positions].sort()).toEqual([...a.positions].sort());
  });

  it('ignores containment edges and honours the direction', async () => {
    const down = await layoutChart(NODES, [...EDGES, edge('backend', 'cli', 'contains')], options);
    expect(down.routes.has('backend→cli')).toBe(false);
    const right = await layoutChart(NODES, EDGES, { ...options, direction: 'RIGHT' });
    expect(crossings(right.positions, right.routes, EDGES)).toBe(0);
  });
});

describe('layoutBoxes', () => {
  const boxes = [
    { id: 'a', width: 100, height: 40 },
    { id: 'b', width: 100, height: 40 },
  ];
  const links = [
    { id: 'a->b', from: 'a', to: 'b', label: { text: 'go', width: 40, height: 16 } },
    { id: 'a->a', from: 'a', to: 'a', label: { text: 'retry', width: 50, height: 16 } },
  ];

  it('places boxes, routes edges and self-loops, and places labels', async () => {
    const out = await layoutBoxes(boxes, links);
    expect(out.positions.size).toBe(2);
    expect(out.positions.get('b')!.x).toBeGreaterThan(out.positions.get('a')!.x);
    expect(out.routes.get('a->b')?.length).toBeGreaterThanOrEqual(2);
    expect(out.routes.has('a->a')).toBe(true);
    expect(out.labels.get('a->b')!.x).toBeGreaterThan(out.positions.get('a')!.x + 100);
    expect(await layoutBoxes(boxes, links)).toEqual(out);
  });
});
