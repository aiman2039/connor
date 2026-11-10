import { describe, expect, it } from 'vitest';

import { DENSE_CARD } from '../chart/density.js';
import { hasLayers, layerIndex, layerModel, layerPartitions, upwardEdges } from './layers.js';
import { layoutChart } from '../chart/layout.js';
import type { FlowEdge, FlowNode, SpecView } from '../api/types.js';

const named = (name: string) => ({ name, line: 1 });
const specs: SpecView[] = [
  { component: '.', flows: [], layers: ['app', 'domain', 'infra'].map(named) },
  { component: 'web', flows: [], layer: named('app') },
  { component: 'core', flows: [], layer: named('domain') },
  { component: 'db', flows: [], layer: named('infra') },
  { component: 'odd', flows: [], layer: named('nope') },
];
const model = layerModel(specs);

describe('layer model', () => {
  it('reads the root order and own layers; children inherit', () => {
    expect(model.order).toEqual(['app', 'domain', 'infra']);
    expect(hasLayers(model)).toBe(true);
    expect(layerIndex(model, 'web')).toBe(0);
    expect(layerIndex(model, 'web/view')).toBe(0);
    expect(layerIndex(model, 'db')).toBe(2);
    expect(layerIndex(model, 'odd')).toBeNull();
    expect(layerIndex(model, 'other')).toBeNull();
    expect(hasLayers(layerModel([{ component: 'a', layer: named('x') }]))).toBe(false);
  });

  it('gives each node a partition (no layer: below the last) and finds upward edges', () => {
    const nodes = ['web', 'core', 'db', 'other'].map((id) => ({ id: `n-${id}`, folder: id }));
    const parts = layerPartitions(nodes, model);
    expect([...parts.values()]).toEqual([0, 1, 2, 3]);
    const edges = [
      { from: 'n-web', to: 'n-core', kind: 'data-flow' },
      { from: 'n-db', to: 'n-core', kind: 'data-flow' },
      { from: 'n-other', to: 'n-web', kind: 'data-flow' },
      { from: 'n-db', to: 'n-web', kind: 'contains' },
      { from: 'n-db', to: 'n-web', kind: 'call-import' },
      { from: 'n-core', to: 'n-web', kind: 'data-flow', inferred: true },
    ];
    expect([...upwardEdges(edges, parts, model.order.length)]).toEqual(['n-db→n-core']);
  });
});

describe('layoutChart with partitions', () => {
  const node = (id: string) => ({ id, slug: id, folder: id, title: id, kind: 'folder' }) as FlowNode;
  const card = { ...DENSE_CARD, columns: 4, titlePx: 15 };

  it('puts each layer in its own band, top layer first, even against the edges', async () => {
    const nodes = ['web', 'core', 'db'].map(node);
    // db -> web goes up; ELK alone would put db above web.
    const edges = [{ from: 'db', to: 'web', kind: 'data-flow' }] as FlowEdge[];
    const partitions = new Map([['web', 0], ['core', 1], ['db', 2]]);
    const out = await layoutChart(nodes, edges, { card, columns: 4, partitions });
    const y = (id: string) => out.positions.get(id)!.y;
    expect(y('web')).toBeLessThan(y('core'));
    expect(y('core')).toBeLessThan(y('db'));
    expect(out.grouped).toBe(false);
  });
});
