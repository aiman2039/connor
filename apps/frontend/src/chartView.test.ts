import { describe, expect, it } from 'vitest';

import { edgeKey, keepTraceEdges } from './chartView.js';

describe('trace edges', () => {
  const edges = [
    { from: 'a', to: 'b' },
    { from: 'b', to: 'c' },
    { from: 'a', to: 'c' }, // connects traced nodes but is not on the trace path
  ];

  it('keeps only the walked edges while a trace is active', () => {
    const walked = new Set([edgeKey({ from: 'a', to: 'b' }), edgeKey({ from: 'b', to: 'c' })]);
    expect(keepTraceEdges(edges, walked)).toEqual([edges[0], edges[1]]);
  });

  it('keeps everything without a trace', () => {
    expect(keepTraceEdges(edges, null)).toEqual(edges);
  });
});
