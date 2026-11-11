import { describe, expect, it } from 'vitest';

import type { EdgeMark, FlowEdge } from '../api/types.js';
import { bundleEdges } from '../chart/density.js';
import { countedPairs } from '../counted/counted.js';
import { MARK_STYLE, RUNTIME_ONLY_STYLE } from '../lens/marks.js';
import { codeEdgeMarks, runtimeOnlyRfEdges } from './chartEdges.js';

const set = (...marks: EdgeMark[]) => new Set<EdgeMark>(marks);
const edge = (from: string, to: string, kind: string, marks: EdgeMark[], inferred = false): FlowEdge => ({ from, to, kind, marks, inferred });

describe('bundled edges', () => {
  it('keeps every mark when parallel edges are bundled', () => {
    const [bundle] = bundleEdges([edge('a', 'b', 'dependency', []), edge('a', 'b', 'data-flow', ['code']), edge('a', 'b', 'uses', ['declared'])]);
    expect(new Set(bundle!.marks)).toEqual(set('code', 'declared'));
  });
});

describe('code edges with marks', () => {
  const look = (edges: FlowEdge[], runtime: string[] = []) => ({ counted: countedPairs(edges), runtime: new Set(runtime) });
  const bundled = (e: FlowEdge) => ({ ...e, count: 1 });

  it('dashes a counted edge that is in code but not declared, and colors a runtime one', () => {
    const e = edge('a', 'b', 'data-flow', ['code']);
    expect(codeEdgeMarks(bundled(e), look([e]))).toEqual({ keys: ['undeclared'], dash: MARK_STYLE.undeclared.dash, runtime: false });
    expect(codeEdgeMarks(bundled(e), look([e], ['a→b']))).toEqual({ keys: ['undeclared', 'runtime'], dash: MARK_STYLE.undeclared.dash, runtime: true });
    const both = edge('a', 'b', 'data-flow', ['code', 'declared']);
    expect(codeEdgeMarks(bundled(both), look([both]))).toEqual({ keys: ['agree'], dash: undefined, runtime: false });
  });

  it('keeps the uncounted look of an edge the check does not count (never a gap style)', () => {
    const http = edge('web', 'api', 'data-flow', ['code'], true);
    expect(codeEdgeMarks(bundled(http), look([http]))).toEqual({ keys: [], dash: undefined, runtime: false });
    expect(codeEdgeMarks(bundled(http), look([http], ['web→api'])).keys).toEqual(['runtime']);
  });

  it('names a declared-only edge with the dash it already has', () => {
    const intent = edge('a', 'b', 'uses', ['declared']);
    expect(codeEdgeMarks(bundled(intent), look([intent]))).toEqual({ keys: ['no-code'], dash: undefined, runtime: false });
  });
});


describe('runtime-only edges', () => {
  it('draws a dotted amber edge labelled `runtime only` per pair', () => {
    const [e] = runtimeOnlyRfEdges([{ from: 'n1', to: 'n2' }], 'routed');
    expect(e).toMatchObject({
      id: 'runtime-only-n1-n2',
      source: 'n1',
      target: 'n2',
      label: 'runtime only',
      type: 'routed',
      className: 'runtime-only-edge',
      style: { stroke: RUNTIME_ONLY_STYLE.color, strokeDasharray: RUNTIME_ONLY_STYLE.dash },
    });
    expect(runtimeOnlyRfEdges([], 'routed')).toEqual([]);
  });
});
