import { describe, expect, it } from 'vitest';

import {
  applySelect,
  commonFolder,
  compareOverlay,
  edgeDetails,
  edgeKey,
  evidenceFor,
  findingFolder,
  filterByRole,
  findingsByFolder,
  flowKey,
  flowOverlay,
  heatByFolder,
  keepTraceEdges,
  pathEdgeKeys,
  proposalsByVisiblePair,
  reachable,
  rolesOf,
  shortestPath,
  snippet,
  violationOverlay,
  visibleOwner,
} from './chartView.js';
import type { CheckDiagnostic } from './types.js';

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


const finding = (code: string, component: string | null, target: string | null, file = 'x/.connor.spec'): CheckDiagnostic => ({
  file,
  line: null,
  code,
  message: '',
  help: null,
  component,
  target,
});

describe('violations overlay', () => {
  const visible = ['.', 'apps/backend', 'apps/cli', 'apps/frontend'];

  it('rolls nested components up to the nearest visible folder', () => {
    expect(visibleOwner('apps/backend/src/check', visible)).toBe('apps/backend');
    expect(visibleOwner('crates/x', visible)).toBe('.');
    expect(visibleOwner('apps/cli', ['apps/backend'])).toBeNull();
  });

  it('colors declared, unused, undeclared and forbidden dependencies; worst wins', () => {
    const intents = [
      { component: 'apps/cli', file: 'apps/cli/.connor.spec', uses: ['apps/backend/src/check', 'apps/backend/src/llm'], never: ['apps/frontend'] },
      { component: 'apps/backend/src/check', file: '', uses: ['apps/backend/src/scope'], never: [] },
    ];
    const diagnostics = [
      finding('C0005', 'apps/cli', 'apps/backend/src/llm'),
      finding('C0010', 'apps/cli', 'apps/frontend'),
      finding('C0004', 'apps/frontend', 'apps/cli'),
    ];
    expect(violationOverlay(intents, diagnostics, visible)).toEqual([
      { from: 'apps/cli', to: 'apps/backend', status: 'unused', pairs: ['apps/cli → apps/backend/src/check', 'apps/cli → apps/backend/src/llm'] },
      { from: 'apps/cli', to: 'apps/frontend', status: 'forbidden', pairs: ['apps/cli → apps/frontend'] },
      { from: 'apps/frontend', to: 'apps/cli', status: 'undeclared', pairs: ['apps/frontend → apps/cli'] },
    ]);
  });

  it('counts findings per visible folder', () => {
    const diagnostics = [
      finding('C0004', 'apps/backend/src/llm', 'x'),
      finding('C0002', null, null, 'apps/cli/.connor'),
      finding('C0001', null, null, 'Cargo.toml'),
    ];
    expect(findingFolder(diagnostics[1]!)).toBe('apps/cli');
    expect([...findingsByFolder(diagnostics, visible)]).toEqual([
      ['apps/backend', 1],
      ['apps/cli', 1],
      ['.', 1],
    ]);
  });
});

describe('declared flows', () => {
  const visible = ['.', 'apps/backend', 'apps/cli'];
  const flow = {
    name: 'check',
    line: 7,
    emits: ['report'],
    steps: [
      { from: { folder: 'apps/cli', symbol: 'execute' }, to: { folder: 'apps/backend/src/check', symbol: 'run' }, line: 8 },
      { from: { folder: 'apps/backend/src/check', symbol: 'run' }, to: { folder: 'apps/backend/src/scip', symbol: null }, line: 9 },
      { from: { folder: 'apps/backend', symbol: null }, to: { folder: 'apps/cli', symbol: null }, line: 10 },
    ],
  };

  it('numbers steps, rolls them up, and marks open steps', () => {
    const open = finding('C0011', 'apps/cli', 'check', 'apps/cli/.connor.spec');
    open.line = 10;
    const { edges, nodes } = flowOverlay({ component: 'apps/cli' }, flow, [open], visible);
    expect(edges).toEqual([
      { from: 'apps/cli', to: 'apps/backend', label: '1. execute → run', open: false },
      { from: 'apps/backend', to: 'apps/cli', label: '3. uses', open: true },
    ]);
    expect([...nodes].sort()).toEqual(['apps/backend', 'apps/cli']);
    expect(flowKey({ component: 'apps/cli' }, flow)).toBe('apps/cli:check');
  });
});

describe('focus and route', () => {
  const edges = [
    { from: 'a', to: 'b' },
    { from: 'b', to: 'c' },
    { from: 'a', to: 'd' },
    { from: 'd', to: 'c' },
    { from: 'c', to: 'a' }, // cycle back to the start
    { from: 'x', to: 'b' },
  ];

  it('walks downstream and upstream without the start node', () => {
    expect([...reachable(edges, 'b', 'down')].sort()).toEqual(['a', 'c', 'd']);
    expect([...reachable(edges, 'b', 'up')].sort()).toEqual(['a', 'c', 'd', 'x']);
    expect(reachable(edges, 'zz', 'down').size).toBe(0);
  });

  it('finds the shortest route deterministically, or none', () => {
    expect(shortestPath(edges, 'a', 'c')).toEqual(['a', 'b', 'c']);
    expect(shortestPath(edges, 'x', 'd')).toEqual(['x', 'b', 'c', 'a', 'd']);
    expect(shortestPath(edges, 'c', 'x')).toBeNull();
    expect(shortestPath(edges, 'a', 'a')).toEqual(['a']);
    expect([...pathEdgeKeys(['a', 'b', 'c'])]).toEqual([edgeKey({ from: 'a', to: 'b' }), edgeKey({ from: 'b', to: 'c' })]);
  });
});

describe('role filter', () => {
  const nodes = [{ role: 'rust-crate' }, { role: 'ts-package' }, { role: null }, { role: 'rust-crate' }];
  it('lists roles and filters, keeping role-less nodes', () => {
    expect(rolesOf(nodes)).toEqual(['rust-crate', 'ts-package']);
    expect(filterByRole(nodes, new Set(['ts-package']))).toEqual([nodes[1], nodes[2]]);
    expect(filterByRole(nodes, new Set())).toEqual(nodes);
  });
});

describe('source evidence', () => {
  it('lists outgoing evidence sorted and parses file:line', () => {
    const edges = [
      { from: 'a', to: 'b', kind: 'data-flow', label: 'run()', evidence: 'src/z.rs:9' },
      { from: 'a', to: 'c', kind: 'dependency', label: null, evidence: 'Cargo.toml:3' },
      { from: 'a', to: 'd', kind: 'contains', label: null, evidence: 'x:1' },
      { from: 'b', to: 'a', kind: 'dependency', label: null, evidence: 'y:1' },
    ];
    expect(evidenceFor(edges, 'a')).toEqual([
      { to: 'c', label: 'dependency', file: 'Cargo.toml', line: 3 },
      { to: 'b', label: 'run()', file: 'src/z.rs', line: 9 },
    ]);
  });
  it('cuts a numbered snippet around a line', () => {
    expect(snippet('a\nb\nc\nd', 2, 1)).toBe('     1  a\n▶    2  b\n     3  c');
  });
});

describe('change heat', () => {
  it('rolls counts up and scales to the hottest', () => {
    const heat = heatByFolder({ 'apps/backend/src/llm': 3, 'apps/backend': 1, 'apps/cli': 2 }, ['.', 'apps/backend', 'apps/cli']);
    expect([...heat]).toEqual([
      ['apps/backend', 1],
      ['apps/cli', 0.5],
    ]);
  });
});

describe('compare overlay', () => {
  it('rolls diff edges up and marks new visible nodes', () => {
    const { edges, addedNodes } = compareOverlay(
      {
        addedNodes: ['apps/backend/src/llm', 'apps/cli'],
        addedEdges: [['apps/cli', 'apps/backend/src/llm']],
        removedEdges: [['apps/cli', 'apps/backend/src/check'], ['apps/backend/src/a', 'apps/backend/src/b']],
      },
      ['.', 'apps/backend', 'apps/cli'],
    );
    expect(edges).toEqual([{ from: 'apps/cli', to: 'apps/backend', change: 'added' }]);
    expect([...addedNodes]).toEqual(['apps/cli']);
  });
});

describe('edge inspector and selection', () => {
  it('merges the edges between two nodes', () => {
    const edges = [
      { from: 'a', to: 'b', kind: 'dependency', label: 'cargo: b', dataType: null, evidence: 'a/Cargo.toml:3', inferred: false },
      { from: 'a', to: 'b', kind: 'data-flow', label: 'run()', dataType: 'Report', evidence: 'a/src/x.rs:9', inferred: false },
      { from: 'a', to: 'b', kind: 'contains', label: null, dataType: null, evidence: null, inferred: false },
      { from: 'b', to: 'a', kind: 'dependency', label: 'x', dataType: null, evidence: 'b:1', inferred: true },
    ];
    const d = edgeDetails(edges, 'a', 'b');
    expect(d.kinds).toEqual(['data-flow', 'dependency']);
    expect(d.labels).toEqual(['cargo: b', 'run()']);
    expect(d.types).toEqual(['Report']);
    expect(d.evidence.map((e) => `${e.file}:${e.line}`)).toEqual(['a/Cargo.toml:3', 'a/src/x.rs:9']);
    expect(d.inferred).toBe(false);
  });

  it('applies select changes', () => {
    const next = applySelect(new Set(['a']), [
      { type: 'select', id: 'b', selected: true },
      { type: 'select', id: 'a', selected: false },
      { type: 'position', id: 'c' },
    ]);
    expect([...next]).toEqual(['b']);
  });
});

describe('common folder', () => {
  it('finds the deepest shared folder', () => {
    expect(commonFolder(['apps/backend/src/a', 'apps/backend/src/b'])).toBe('apps/backend/src');
    expect(commonFolder(['apps/cli', 'crates/x'])).toBe('.');
    expect(commonFolder(['apps/cli'])).toBe('apps/cli');
    expect(commonFolder(['.', 'apps'])).toBe('.');
  });
});

describe('proposals', () => {
  it('groups unapproved proposals by visible pair', () => {
    const folders: Record<string, string> = { fe: 'apps/frontend', routes: 'apps/backend/src/routes', be: 'apps/backend' };
    const edges = [
      { from: 'fe', to: 'routes', kind: 'proposed', label: 'HTTP', dataType: null, evidence: 'apps/frontend/src/api.ts:3' },
      { from: 'fe', to: 'be', kind: 'data-flow', label: 'x', dataType: null, evidence: 'y:1' },
    ];
    const groups = proposalsByVisiblePair(edges, (id) => folders[id], ['.', 'apps/frontend', 'apps/backend']);
    expect([...groups.values()]).toEqual([
      {
        from: 'apps/frontend',
        to: 'apps/backend',
        items: [{ fromFolder: 'apps/frontend', toFolder: 'apps/backend/src/routes', label: 'HTTP', dataType: null, evidence: 'apps/frontend/src/api.ts:3' }],
      },
    ]);
  });
});

