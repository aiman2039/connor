import { describe, expect, it } from 'vitest';

import {
  applySelect,
  cycleHulls,
  commonFolder,
  compareOverlay,
  dimmedForStale,
  refreshSummary,
  staleBadge,
  staleFolders,
  staleHint,
  statusLabel,
  edgeDetails,
  selectionContext,
  edgeKey,
  evidenceFor,
  evidencePath,
  groupEvidence,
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
  within,
} from './chartView.js';
import type { CheckDiagnostic } from '../api/types.js';

describe('cycles', () => {
  const edge = { from: 'a', to: 'b' };

  it('marks the edges of a cycle, above undeclared and below forbidden', () => {
    const intents = [{ component: 'a', file: 'a/.connor.md', uses: ['b'], never: [] }];
    expect(violationOverlay(intents, [], ['a', 'b'], [{ edges: [edge] }])[0]!.status).toBe('cycle');
    const forbidden = [{ file: 'a/x.rs', line: 1, code: 'C0010', message: 'm', help: null, component: 'a', target: 'b' }];
    expect(violationOverlay(intents, forbidden, ['a', 'b'], [{ edges: [edge] }])[0]!.status).toBe('forbidden');
  });

  it('draws a hull around the visible cards of a cycle', () => {
    const cards = [
      { folder: 'a', x: 0, y: 0 },
      { folder: 'b', x: 300, y: 100 },
      { folder: 'c', x: 900, y: 900 },
    ];
    const [hull] = cycleHulls([{ id: 'cycle-1', members: ['a/in', 'b'] }], cards, { width: 100, height: 50 });
    expect(hull).toMatchObject({ id: 'hull-cycle-1', x: -14, y: -14, width: 428, height: 178 });
  });

  it('draws no hull when a cycle rolls up into one card', () => {
    const cards = [{ folder: 'a', x: 0, y: 0 }];
    expect(cycleHulls([{ id: 'c', members: ['a/x', 'a/y'] }], cards, { width: 100, height: 50 })).toEqual([]);
  });
});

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


const finding = (code: string, component: string | null, target: string | null, file = 'x/.connor.md'): CheckDiagnostic => ({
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
      { component: 'apps/cli', file: 'apps/cli/.connor.md', uses: ['apps/backend/src/check', 'apps/backend/src/llm'], never: ['apps/frontend'] },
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
      finding('C0002', null, null, 'apps/cli/.connor.jsonc'),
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
    emits: [{ event: { folder: 'apps/backend/src/check', symbol: 'CheckReport' }, line: 11 }],
    steps: [
      { from: { folder: 'apps/cli', symbol: 'execute' }, to: { folder: 'apps/backend/src/check', symbol: 'run' }, kind: 'call' as const, line: 8 },
      { from: { folder: 'apps/backend/src/check', symbol: 'run' }, to: { folder: 'apps/backend/src/scip', symbol: null }, kind: 'call' as const, line: 9 },
      { from: { folder: 'apps/backend', symbol: null }, to: { folder: 'apps/cli', symbol: null }, kind: 'call' as const, line: 10 },
    ],
  };

  it('numbers steps, rolls them up, and marks open steps', () => {
    const open = finding('C0011', 'apps/cli', 'check', 'apps/cli/.connor.md');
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
    expect(evidenceFor(edges, 'a')).toMatchObject([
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

describe('folder helpers', () => {
  it('treats a folder as containing itself and its children only', () => {
    expect(within('a/b', '.')).toBe(true);
    expect(within('a', 'a')).toBe(true);
    expect(within('a/b', 'a')).toBe(true);
    expect(within('ab', 'a')).toBe(false);
    expect(within('a', 'a/b')).toBe(false);
  });

  it('picks the deepest visible owner', () => {
    expect(visibleOwner('a/b/c', ['.', 'a', 'a/b'])).toBe('a/b');
    expect(visibleOwner('a/bc', ['.', 'a', 'a/b'])).toBe('a');
  });

  it('places findings by component, else by file folder', () => {
    expect(findingFolder({ component: 'x', file: 'y/z.rs' })).toBe('x');
    expect(findingFolder({ component: null, file: 'a/b/.connor.jsonc' })).toBe('a/b');
    expect(findingFolder({ component: null, file: 'Cargo.toml' })).toBe('.');
    expect(findingFolder({ component: null, file: '/abs' })).toBe('.');
  });

  it('finds no common folder in an empty list', () => {
    expect(commonFolder([])).toBe('.');
    expect(commonFolder(['a/b', 'a/b/c', 'a/bc'])).toBe('a');
  });
});

describe('overlay edge cases', () => {
  it('drops dependencies inside one visible node or without a visible owner', () => {
    const intents = [{ component: 'a/x', file: 'a/x/.connor.md', uses: ['a/y', 'b'], never: [] }];
    const diagnostics = [finding('C0004', 'a/x', null), finding('C9999', 'a/x', 'b')];
    expect(violationOverlay(intents, diagnostics, ['a'])).toEqual([]);
    expect(violationOverlay(intents, diagnostics, ['a', 'b'])).toEqual([
      { from: 'a', to: 'b', status: 'ok', pairs: ['a/x → b'] },
    ]);
  });

  it('ignores findings outside every visible folder', () => {
    expect([...findingsByFolder([finding('C0004', 'z', 'y')], ['a'])]).toEqual([]);
  });

  it('keeps step numbers for steps inside one node and reads open steps of the root spec', () => {
    const flow = {
      name: 'f',
      line: 1,
      emits: [],
      steps: [
        { from: { folder: 'a/x', symbol: 'run' }, to: { folder: 'a/y', symbol: null }, kind: 'call' as const, line: 2 },
        { from: { folder: 'a', symbol: null }, to: { folder: 'b', symbol: 'go' }, kind: 'call' as const, line: 3 },
        { from: { folder: 'b', symbol: null }, to: { folder: 'zz', symbol: null }, kind: 'call' as const, line: 4 },
      ],
    };
    const open = finding('C0011', '.', 'f', '.connor.md');
    open.line = 3;
    const otherFlow = finding('C0011', '.', 'g', '.connor.md');
    otherFlow.line = 2;
    const { edges, nodes } = flowOverlay({ component: '.' }, flow, [open, otherFlow], ['a', 'b']);
    expect(edges).toEqual([{ from: 'a', to: 'b', label: '2. go', open: true }]);
    expect([...nodes].sort()).toEqual(['a', 'b']);
  });

  it('scales heat to zero when nothing changed and skips hidden folders', () => {
    expect([...heatByFolder({ a: 0, 'a/b': 0 }, ['a'])]).toEqual([['a', 0]]);
    expect([...heatByFolder({ z: 4 }, ['a'])]).toEqual([]);
  });

  it('keeps removed edges unless the same visible pair was also added', () => {
    const { edges, addedNodes } = compareOverlay(
      { addedNodes: ['hidden'], addedEdges: [['a', 'b']], removedEdges: [['a/x', 'b'], ['b', 'a']] },
      ['a', 'b'],
    );
    expect(edges).toEqual([
      { from: 'a', to: 'b', change: 'added' },
      { from: 'b', to: 'a', change: 'removed' },
    ]);
    expect(addedNodes.size).toBe(0);
  });
});

describe('evidence edge cases', () => {
  it('keeps unparsable evidence without a line and drops edges without evidence', () => {
    const edges = [
      { from: 'a', to: 'b', kind: 'dependency', label: null, evidence: 'Cargo.toml' },
      { from: 'a', to: 'c', kind: 'dependency', label: null, evidence: null },
      { from: 'a', to: 'd', label: null, evidence: 'x.rs:12' },
    ];
    expect(evidenceFor(edges, 'a')).toMatchObject([
      { to: 'b', label: 'dependency', file: 'Cargo.toml', line: null },
      { to: 'd', label: '', file: 'x.rs', line: 12 },
    ]);
  });

  it('clamps snippets to the file and uses a radius of four by default', () => {
    const text = Array.from({ length: 20 }, (_, i) => `l${i + 1}`).join('\n');
    expect(snippet(text, 1, 1).split('\n')).toEqual(['▶    1  l1', '     2  l2']);
    expect(snippet(text, 20, 2).split('\n')).toHaveLength(3);
    expect(snippet(text, 10).split('\n')).toHaveLength(9);
  });

  it('marks merged edges inferred when any of them is', () => {
    const d = edgeDetails(
      [
        { from: 'a', to: 'b', kind: 'proposed', label: 'q', dataType: null, evidence: 'x:1', inferred: true },
        { from: 'a', to: 'b', kind: 'dependency', label: 'q', dataType: null, evidence: 'y:2', inferred: false },
      ],
      'a',
      'b',
    );
    expect([d.kinds, d.labels, d.inferred]).toEqual([['dependency', 'proposed'], ['q'], true]);
    expect(edgeDetails([], 'a', 'b')).toEqual({ kinds: [], labels: [], types: [], evidence: [], inferred: false });
  });

  it('does not change the selection it was given', () => {
    const current = new Set(['a']);
    applySelect(current, [
      { type: 'select', id: 'a', selected: false },
      { type: 'select', selected: true },
    ]);
    expect([...current]).toEqual(['a']);
  });

  it('skips proposals without evidence, unknown nodes or one visible node', () => {
    const folders: Record<string, string> = { x: 'a/x', y: 'a/y', b: 'b' };
    const edges = [
      { from: 'x', to: 'y', kind: 'proposed', label: 'l', dataType: null, evidence: 'f:1' },
      { from: 'x', to: 'b', kind: 'proposed', label: 'l', dataType: null, evidence: null },
      { from: 'x', to: 'nope', kind: 'proposed', label: 'l', dataType: null, evidence: 'f:1' },
      { from: 'x', to: 'b', kind: 'proposed', label: null, dataType: 'T', evidence: 'f:2' },
    ];
    const groups = proposalsByVisiblePair(edges, (id) => folders[id], ['a', 'b']);
    expect([...groups.keys()]).toEqual([edgeKey({ from: 'a', to: 'b' })]);
    expect(groups.get(edgeKey({ from: 'a', to: 'b' }))!.items).toEqual([
      { fromFolder: 'a/x', toFolder: 'b', label: '', dataType: 'T', evidence: 'f:2' },
    ]);
  });

  it('builds no path keys for a single node', () => {
    expect(pathEdgeKeys(['a']).size).toBe(0);
  });
});

describe('selectionContext', () => {
  it('lists nodes and the edges between them with evidence', () => {
    const nodes = [
      { id: 'a', title: 'backend', folder: 'apps/backend' },
      { id: 'b', title: 'compat', folder: 'crates/compat' },
      { id: 'c', title: 'cli', folder: 'apps/cli' },
    ];
    const edges = [
      { from: 'a', to: 'b', kind: 'data-flow', label: 'calls chat_to_responses', dataType: null, evidence: 'apps/backend/src/x.rs:12', inferred: false },
      { from: 'a', to: 'c', kind: 'dependency', label: null, dataType: null, evidence: null, inferred: false },
      { from: 'a', to: 'b', kind: 'contains', label: null, dataType: null, evidence: null, inferred: false },
    ];
    expect(selectionContext(nodes, edges, ['a', 'b'])).toBe(
      [
        'Selected on the chart:',
        '- backend (apps/backend)',
        '- compat (crates/compat)',
        '- edge backend -> compat: data-flow',
        '  - apps/backend/src/x.rs:12 calls chat_to_responses',
      ].join('\n'),
    );
    expect(selectionContext(nodes, edges, [], [{ from: 'a', to: 'c' }])).toBe(
      ['Selected on the chart:', '- edge backend -> cli: dependency'].join('\n'),
    );
  });
});

describe('stale components', () => {
  const stale = { state: 'stale', reason: 'edges 1→2' } as const;
  const fresh = { state: 'fresh' } as const;
  const unreviewed = { state: 'unreviewed' } as const;

  const nodes = [
    { folder: 'b', freshness: stale },
    { folder: 'a', freshness: fresh },
    { folder: 'c', freshness: stale },
    { folder: 'd', freshness: unreviewed },
  ];

  it('lists stale folders in order', () => {
    expect(staleFolders(nodes)).toEqual(['b', 'c']);
    expect(staleFolders([])).toEqual([]);
  });

  it('dims only fresh nodes, and only while the overlay is on', () => {
    expect(dimmedForStale({ freshness: fresh }, true)).toBe(true);
    expect(dimmedForStale({ freshness: stale }, true)).toBe(false);
    expect(dimmedForStale({ freshness: fresh }, false)).toBe(false);
  });

  it('shows the badge and its reason only for stale nodes in components mode', () => {
    expect(staleBadge({ freshness: stale }, true)).toEqual({ stale: true, staleReason: 'edges 1→2' });
    expect(staleBadge({ freshness: stale }, false)).toEqual({ stale: false, staleReason: null });
    expect(staleBadge({ freshness: unreviewed }, true)).toEqual({ stale: false, staleReason: null });
  });

  it('gives a hint only for stale nodes', () => {
    expect(staleHint({ freshness: stale })).toBe('Stale: edges 1→2');
    expect(staleHint({ freshness: fresh })).toBeNull();
  });

  it('says when a component was never reviewed', () => {
    expect(statusLabel('approved', { freshness: unreviewed })).toBe('approved · unreviewed');
    expect(statusLabel('approved', { freshness: fresh })).toBe('approved');
    expect(statusLabel('draft', { freshness: stale })).toBe('draft');
  });

  it('summarizes refresh results', () => {
    expect(refreshSummary({ refreshed: [], failed: [] })).toEqual({
      text: 'No stale components to refresh.',
      level: 'info',
    });
    expect(refreshSummary({ refreshed: ['a', 'b'], failed: [] })).toEqual({
      text: 'Refreshed 2 description(s) as draft: a, b',
      level: 'info',
    });
    expect(refreshSummary({ refreshed: ['a'], failed: [{ component: 'c', error: 'timeout' }] })).toEqual({
      text: 'Refreshed 1 description(s) as draft: a; 1 failed (c: timeout)',
      level: 'warn',
    });
  });
});

describe('evidence with a code excerpt', () => {
  it('keeps the file and line apart from the excerpt', () => {
    const [ev] = evidenceFor([{ from: 'a', to: 'b', kind: 'call', label: 'x', evidence: 'src/a.rs:19 (use b::C;)' }], 'a');
    expect([ev!.file, ev!.line]).toEqual(['src/a.rs', 19]);
  });
});

describe('groupEvidence', () => {
  const ev = (to: string, file: string, kind: string) => ({ to, label: '', file, line: 1, kind });
  const folders: Record<string, string> = { child: 'apps/b/src/x', other: 'crates/o' };

  it('sorts evidence by what each link is and closes tests', () => {
    const groups = groupEvidence(
      [
        ev('other', 'apps/b/Cargo.toml', 'dependency'),
        ev('other', 'apps/b/src/r.rs', 'data-flow'),
        ev('child', 'apps/b/src/main.rs', 'data-flow'),
        ev('child', 'apps/b/tests/a.rs', 'data-flow'),
      ],
      'apps/b',
      (id) => folders[id],
    );
    expect(groups.map((g) => [g.title, g.items.length, g.collapsed])).toEqual([
      ['Depends on', 1, false],
      ['Sends data to', 1, false],
      ['Internal modules', 1, false],
      ['Exercised by tests', 1, true],
    ]);
  });

  it('shortens paths inside the component', () => {
    expect(evidencePath('apps/b/src/routes/mod.rs', 'apps/b')).toBe('routes/mod.rs');
    expect(evidencePath('apps/b/Cargo.toml', 'apps/b')).toBe('Cargo.toml');
    expect(evidencePath('crates/o/lib.rs', 'apps/b')).toBe('crates/o/lib.rs');
  });
});
