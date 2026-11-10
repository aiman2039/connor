import { describe, expect, it } from 'vitest';

import type { CheckClaim, CheckDiagnostic, FlowEdge } from '../api/types.js';
import { buildDsm, cellKey, dependencyOrder, edgeCount, instabilityText, rowNames, shortName, stateCounts, summaryCount } from './dsm.js';

const nodes = ['app', 'core', 'db', 'ui', 'ui/widgets'].map((f) => ({ id: `id-${f}`, folder: f }));
const edge = (from: string, to: string, extra: Partial<FlowEdge> = {}): FlowEdge => ({
  from: `id-${from}`,
  to: `id-${to}`,
  kind: 'data-flow',
  label: 'run()',
  dataType: null,
  ...extra,
});
const uses = (from: string, to: string, state: 'proven' | 'open'): CheckClaim => ({
  id: `${from}|uses|${to}`,
  component: from,
  kind: 'uses',
  file: `${from}/.connor.md`,
  line: 1,
  from,
  to,
  label: `uses ${to}`,
  verdict: { state },
});
const diag = (code: string, component: string, target: string): CheckDiagnostic => ({
  file: `${component}/x.rs`,
  line: 1,
  code,
  message: '',
  help: null,
  component,
  target,
});

describe('summaryCount and edgeCount', () => {
  it('counts names and the +N tail', () => {
    expect(summaryCount('a(), b(), c(), +4')).toBe(7);
    expect(summaryCount('Thing')).toBe(1);
    expect(summaryCount(null)).toBe(0);
  });

  it('adds calls and types, counts a types-only edge once, a manifest edge as 1', () => {
    expect(edgeCount({ kind: 'data-flow', label: 'a(), b()', dataType: 'T, U, +1' })).toBe(5);
    expect(edgeCount({ kind: 'data-flow', label: 'T, U', dataType: 'T, U' })).toBe(2);
    expect(edgeCount({ kind: 'dependency', label: 'cargo: core', dataType: null })).toBe(1);
    expect(edgeCount({ kind: 'data-flow', inferred: true, label: 'GET /a, POST /b', dataType: 'HTTP JSON' })).toBe(2);
  });
});

describe('buildDsm', () => {
  const edges = [
    edge('app', 'core', { label: 'a(), b()', dataType: 'T', evidence: 'app/main.rs:3' }),
    edge('app', 'core', { kind: 'dependency', label: 'cargo: core' }),
    edge('core', 'db'),
    edge('ui', 'db'),
    edge('ui', 'ui/widgets'),
    edge('app', 'ui', { kind: 'contains' }),
    edge('db', 'app', { kind: 'uses' }),
  ];
  const check = {
    claims: [uses('app', 'core', 'proven'), uses('app', 'db', 'open')],
    exceptions: [],
    diagnostics: [diag('C0004', 'core', 'db'), diag('C0010', 'ui', 'db')],
    cycles: [],
  };

  it('counts symbols per pair and skips containment and declared-only edges', () => {
    const dsm = buildDsm(nodes, edges, null);
    expect(dsm.cells.get(cellKey('app', 'core'))).toMatchObject({ count: 4, state: 'code', evidence: 'app/main.rs:3' });
    expect(dsm.cells.has(cellKey('app', 'ui'))).toBe(false);
    expect(dsm.cells.has(cellKey('db', 'app'))).toBe(false);
  });

  it('colors cells by the check: declared, unused, undeclared, forbidden', () => {
    const dsm = buildDsm(nodes, edges, check);
    expect(dsm.cells.get(cellKey('app', 'core'))?.state).toBe('ok');
    expect(dsm.cells.get(cellKey('app', 'db'))).toMatchObject({ state: 'unused', count: 0 });
    expect(dsm.cells.get(cellKey('core', 'db'))?.state).toBe('undeclared');
    expect(dsm.cells.get(cellKey('ui', 'db'))?.state).toBe('forbidden');
    expect(dsm.cells.get(cellKey('ui', 'ui/widgets'))?.state).toBe('code');
    expect(stateCounts(dsm).get('ok')).toBe(1);
  });

  it('computes fan-in, fan-out and instability from code, not from a parent into its child', () => {
    const dsm = buildDsm(nodes, edges, check);
    expect(dsm.metrics.get('app')).toEqual({ fanIn: 0, fanOut: 1, instability: 1 });
    expect(dsm.metrics.get('db')).toEqual({ fanIn: 2, fanOut: 0, instability: 0 });
    expect(dsm.metrics.get('ui')).toMatchObject({ fanIn: 0, fanOut: 1 });
    expect(dsm.metrics.get('ui/widgets')).toMatchObject({ fanIn: 0, fanOut: 0 });
    expect(instabilityText(dsm.metrics.get('ui/widgets')!)).toBe('–');
    expect(instabilityText(dsm.metrics.get('ui')!)).toBe('1.00');
  });

  it('orders rows dependencies first, by name, or by instability', () => {
    expect(buildDsm(nodes, edges, null).folders).toEqual(['db', 'ui/widgets', 'core', 'ui', 'app']);
    expect(buildDsm(nodes, edges, null, 'name').folders).toEqual(['app', 'core', 'db', 'ui', 'ui/widgets']);
    expect(buildDsm(nodes, edges, null, 'instability').folders[0]).toBe('db');
  });

  it('orders rows by spec layer, bottom layer first, unlayered last', () => {
    const named = (name: string) => ({ name, line: 1 });
    const specs = [
      { component: '.', flows: [], layers: [named('top'), named('bottom')] },
      { component: 'app', flows: [], layer: named('top') },
      { component: 'ui', flows: [], layer: named('top') },
      { component: 'db', flows: [], layer: named('bottom') },
    ];
    const withSpecs = { claims: [], exceptions: [], diagnostics: [], cycles: [], specs };
    // ui/widgets inherits `top` from ui; core has no layer.
    expect(buildDsm(nodes, edges, withSpecs, 'layer').folders).toEqual(['db', 'ui/widgets', 'ui', 'app', 'core']);
  });
});

describe('dependencyOrder', () => {
  it('puts cycle members last and marks them', () => {
    const cell = (from: string, to: string, inferred = false) => [cellKey(from, to), { from, to, count: 1, inferred }] as const;
    const cells = new Map([cell('a', 'b'), cell('b', 'a'), cell('c', 'd'), cell('e', 'a')]);
    const { order, cyclic } = dependencyOrder(['a', 'b', 'c', 'd', 'e'], cells);
    expect(order).toEqual(['d', 'c', 'a', 'b', 'e']);
    expect([...cyclic].sort()).toEqual(['a', 'b']);
  });

  it('ignores textual HTTP matches, so they make no cycle', () => {
    const cells = new Map([
      [cellKey('web', 'api'), { from: 'web', to: 'api', count: 2, inferred: true }],
      [cellKey('api', 'web'), { from: 'api', to: 'web', count: 1, inferred: false }],
    ]);
    const { order, cyclic } = dependencyOrder(['api', 'web'], cells);
    expect(order).toEqual(['web', 'api']);
    expect(cyclic.size).toBe(0);
  });

  it('marks HTTP and import-name cells inferred and leaves them out of the metrics', () => {
    const dsm = buildDsm(
      nodes,
      [
        edge('ui', 'core', { inferred: true, label: 'GET /x', dataType: 'HTTP JSON' }),
        edge('app', 'db', { kind: 'call-import', label: 'imports db' }),
        edge('app', 'core'),
        edge('app', 'core', { kind: 'call-import', label: 'imports core' }),
      ],
      null,
    );
    expect(dsm.cells.get(cellKey('ui', 'core'))).toMatchObject({ inferred: true, count: 1 });
    expect(dsm.cells.get(cellKey('app', 'db'))).toMatchObject({ inferred: true, count: 1 });
    expect(dsm.cells.get(cellKey('app', 'core'))).toMatchObject({ inferred: false, count: 2 });
    expect(dsm.metrics.get('ui')?.fanOut).toBe(0);
    expect(dsm.metrics.get('app')?.fanOut).toBe(1);
  });
});

describe('shortName', () => {
  it('keeps the last two segments', () => {
    expect(shortName('apps/backend/src/check')).toBe('src/check');
    expect(shortName('.')).toBe('.');
  });

  it('rowNames uses the whole folder when short names repeat', () => {
    const names = rowNames(['apps/backend/src/api', 'apps/frontend/src/api', 'apps/cli']);
    expect([...names.values()]).toEqual(['apps/backend/src/api', 'apps/frontend/src/api', 'apps/cli']);
    expect(rowNames(['a/b/c']).get('a/b/c')).toBe('b/c');
  });
});
