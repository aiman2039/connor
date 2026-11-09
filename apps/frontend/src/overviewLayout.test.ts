import { describe, expect, it } from 'vitest';
import { DENSE_CARD } from './density.js';
import { frameBoxes, groupOf, layoutOverview, roundedPath, routeMidpoint, type Point } from './overviewLayout.js';
import type { FlowEdge, FlowNode } from './types.js';

const node = (id: string, folder: string) => ({ id, folder }) as FlowNode;
const edge = (from: string, to: string, kind = 'dependency') => ({ from, to, kind }) as FlowEdge;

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

/** True when segment a-b passes through the inside of the card at `p`. */
function crossesCard(a: Point, b: Point, p: Point): boolean {
  const [minX, maxX] = [Math.min(a.x, b.x), Math.max(a.x, b.x)];
  const [minY, maxY] = [Math.min(a.y, b.y), Math.max(a.y, b.y)];
  return minX < p.x + DENSE_CARD.width && maxX > p.x && minY < p.y + DENSE_CARD.height && maxY > p.y;
}

describe('layoutOverview', () => {
  it('routes every link around the cards', () => {
    const many = Array.from({ length: 14 }, (_, i) => node(`n${i}`, `crates/n${i}`));
    const links = many.slice(1).map((n, i) => edge(i % 2 ? many[0]!.id : many[i]!.id, n.id));
    for (const [nodes, edges] of [[NODES, EDGES], [many, links]] as const) {
      const { positions, routes } = layoutOverview(nodes, edges);
      expect(routes.size).toBeGreaterThan(0);
      for (const route of routes.values()) {
        for (let i = 1; i < route.length; i++) {
          for (const p of positions.values()) expect(crossesCard(route[i - 1]!, route[i]!, p)).toBe(false);
        }
      }
    }
  });

  it('merges parallel links and ignores containment', () => {
    const { routes } = layoutOverview(NODES, [...EDGES, edge('backend', 'cli', 'contains')]);
    expect(routes.size).toBe(9);
  });

  it('puts the group that depends on others first and is deterministic', () => {
    const a = layoutOverview(NODES, EDGES);
    const b = layoutOverview([...NODES].reverse(), [...EDGES].reverse());
    expect(a.positions.get('backend')!.y).toBeLessThan(a.positions.get('relay')!.y);
    expect([...b.positions].sort()).toEqual([...a.positions].sort());
  });
});

describe('frameBoxes', () => {
  it('draws one frame per top-level folder around its cards', () => {
    const frames = frameBoxes([
      { folder: 'apps/a', x: 20, y: 44 },
      { folder: 'apps/b', x: 300, y: 44 },
      { folder: 'crates/c', x: 20, y: 300 },
    ]);
    expect(frames.map((f) => f.label)).toEqual(['apps/', 'crates/']);
    expect(frames[0]).toMatchObject({ x: 0, y: 0, width: 280 + DENSE_CARD.width + 40 });
  });

  it('draws nothing when one folder holds everything', () => {
    expect(frameBoxes([{ folder: 'apps/a', x: 0, y: 0 }])).toEqual([]);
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

  it('groups by the first path segment', () => {
    expect([groupOf('crates/x/y'), groupOf('.')]).toEqual(['crates', '.']);
  });
});
