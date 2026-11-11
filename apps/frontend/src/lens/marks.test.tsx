import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { EdgeMark, FlowEdge } from '../api/types.js';
import { EdgeMarks } from './EdgeMarks.js';
import { ComponentEdges } from './ComponentEdges.js';
import { MARK_STYLE, edgeShown, markGap, markKeys, neighborEdges, notInSpec, overlayMarks, pairMarks, runtimeOnlyPairs, runtimePairs } from './marks.js';
import { chartLegend, type LegendInputs } from './legend.js';

const set = (...marks: EdgeMark[]) => new Set<EdgeMark>(marks);
const edge = (from: string, to: string, kind: string, marks: EdgeMark[]): FlowEdge => ({ from, to, kind, marks });

describe('edge marks', () => {
  it('shows the gap only where declared and in code disagree', () => {
    expect(markGap(set('declared', 'code'))).toBeNull();
    expect(markGap(set('declared', 'code', 'runtime'))).toBeNull();
    expect(markGap(set('code'))).toBe('undeclared');
    expect(markGap(set('code', 'runtime'))).toBe('undeclared');
    expect(markGap(set('declared'))).toBe('no-code');
    expect(markGap(set('runtime'))).toBeNull();
    expect(markGap(set())).toBeNull();
  });

  it('joins the marks of every edge of a pair and adds runtime from the trace', () => {
    const edges = [edge('a', 'b', 'data-flow', ['code']), edge('a', 'b', 'uses', ['declared']), edge('b', 'a', 'data-flow', ['code'])];
    expect(pairMarks(edges, 'a', 'b', false)).toEqual(set('code', 'declared'));
    expect(pairMarks(edges, 'a', 'b', true)).toEqual(set('code', 'declared', 'runtime'));
    expect(pairMarks(edges, 'b', 'a', false)).toEqual(set('code'));
    expect(pairMarks(edges, 'a', 'c', false)).toEqual(set());
    expect(runtimePairs([{ from: 'a', to: 'b' }])).toEqual(new Set(['a→b']));
    expect(runtimePairs(null)).toEqual(new Set());
  });

  it('gives each mark combination its legend keys', () => {
    expect(markKeys(set('declared', 'code'))).toEqual(['agree']);
    expect(markKeys(set('code', 'runtime'))).toEqual(['undeclared', 'runtime']);
    expect(markKeys(set('declared'))).toEqual(['no-code']);
    expect(markKeys(set('runtime'))).toEqual(['runtime']);
    expect(markKeys(set())).toEqual([]);
  });
});

describe('mark styles', () => {
  it('never draws a mark red', () => {
    for (const style of Object.values(MARK_STYLE)) expect(style.color).not.toContain('danger');
  });
});

describe('marks legend', () => {
  const off: LegendInputs = { check: null, flow: null, compare: null, runtime: null, thread: null, code: false, proposals: 0, upward: 0 };

  it('lists the marks on screen in table order', () => {
    const groups = chartLegend({ ...off, marks: ['runtime', 'undeclared', 'agree'] });
    expect(groups.map((g) => [g.title, g.rows.map((r) => r.label)])).toEqual([
      ['Marks', ['declared and in code', 'in code, not declared', 'also seen at runtime']],
    ]);
    expect(chartLegend({ ...off, marks: [] })).toEqual([]);
  });
});

describe('EdgeMarks inspector section', () => {
  const html = (marks: Set<EdgeMark>, traceLoaded = false) => renderToStaticMarkup(<EdgeMarks marks={marks} traceLoaded={traceLoaded} />);

  it('lists every mark, on or off, and the gap', () => {
    const out = html(set('code'));
    expect(out).toContain('Known from');
    expect(out).toContain('mark-on" title="a resolved (SCIP) reference, or an HTTP call to a route">in code');
    expect(out).toContain('not declared');
    expect(out).toContain('seen at runtime: no trace');
    expect(out).toContain('Gap: in code, not declared');
  });

  it('shows the declared-only gap, and runtime once a trace is loaded', () => {
    const out = html(set('declared'), true);
    expect(out).toContain('Gap: declared, never in code');
    expect(out).toContain('not seen at runtime');
    expect(html(set('declared', 'code', 'runtime'), true)).not.toContain('Gap');
  });

  it('shows nothing for an edge with no marks', () => {
    expect(html(set())).toBe('');
  });
});

describe('component dependencies', () => {
  const folderOf = (id: string) => `f/${id}`;
  const edges = [
    edge('a', 'b', 'data-flow', ['code']),
    edge('a', 'b', 'uses', ['declared']),
    edge('a', 'c', 'data-flow', ['code']),
    edge('a', 'd', 'uses', ['declared']),
    edge('e', 'a', 'data-flow', ['code']),
    edge('a', 'f', 'contains', []),
  ];

  it('lists each other card once with the marks of the pair, runtime from the trace by folder', () => {
    const { dependsOn, usedBy } = neighborEdges(edges, 'a', runtimePairs([{ from: 'f/a', to: 'g' }, { from: 'f/a', to: 'f/c' }]), folderOf);
    expect(dependsOn.map((n) => [n.other, [...n.marks].sort()])).toEqual([
      ['b', ['code', 'declared']],
      ['c', ['code', 'runtime']],
      ['d', ['declared']],
    ]);
    expect(usedBy.map((n) => n.other)).toEqual(['e']);
  });

  it('lists a pair seen only at runtime, with no edge, as not in the spec (#825)', () => {
    const runtime = runtimePairs([{ from: 'f/a', to: 'f/g' }, { from: 'f/h', to: 'f/a' }]);
    const { dependsOn, usedBy } = neighborEdges(edges, 'a', runtime, folderOf, ['a', 'b', 'g', 'h']);
    expect(dependsOn.find((n) => n.other === 'g')?.marks).toEqual(set('runtime'));
    expect(usedBy.find((n) => n.other === 'h')?.marks).toEqual(set('runtime'));
    expect(notInSpec(dependsOn).map((n) => n.other)).toEqual(['c', 'g']);
    // Without the cards on screen there is no other end to list.
    expect(neighborEdges(edges, 'a', runtime, folderOf).dependsOn.some((n) => n.other === 'g')).toBe(false);
  });

  it('flags only edges in code or seen at runtime that are not declared', () => {
    const { dependsOn, usedBy } = neighborEdges(edges, 'a', new Set(), folderOf);
    expect(notInSpec(dependsOn).map((n) => n.other)).toEqual(['c']);
    expect(notInSpec(usedBy).map((n) => n.other)).toEqual(['e']);
  });

  it('renders the not-in-spec callout with Declare, in amber and never red', () => {
    const out = renderToStaticMarkup(
      <ComponentEdges
        id="a"
        edges={edges}
        runtimeSeen={null}
        titleOf={(id) => id.toUpperCase()}
        folderOf={folderOf}
        onSelectEdge={() => {}}
        declare={(from, to) => <i>{`declare ${from} ${to}`}</i>}
      />,
    );
    expect(out).toContain('2 edges not in the spec');
    expect(out).toContain('declare f/a f/c');
    expect(out).toContain('declare f/e f/a');
    expect(out).not.toContain('declare f/a f/b');
    expect(out).toContain('Depends on');
    expect(out).toContain('Used by');
    expect(out).not.toMatch(/danger|\bred\b/);
  });

  it('offers Show calls on an edge in code, and the chips say spec', () => {
    const out = renderToStaticMarkup(
      <ComponentEdges
        id="a"
        edges={[...edges, edge('g', 'a', 'call', ['runtime'])]}
        runtimeSeen={null}
        titleOf={(id) => id.toUpperCase()}
        folderOf={folderOf}
        onSelectEdge={() => {}}
        calls={(from, to) => <i>{`calls ${from} ${to}`}</i>}
      />,
    );
    // A → C and E → A are in code; G → A is seen at runtime only, so it has no calls.
    expect(out.match(/Show calls/g)).toHaveLength(2);
    expect(out).toContain('seen at runtime only');
    // The calls show only after a click.
    expect(out).not.toContain('calls f/');
    expect(out).toMatch(/>spec</);
    expect(out).not.toMatch(/>declared</);
  });

  it('shows nothing for a card with no marked edges', () => {
    const out = renderToStaticMarkup(
      <ComponentEdges id="z" edges={edges} runtimeSeen={null} titleOf={(id) => id} folderOf={folderOf} onSelectEdge={() => {}} />,
    );
    expect(out).toBe('');
  });
});

describe('Show edges', () => {
  it('hides an edge only when none of its marks is shown, and never a finding', () => {
    const noCode = set('declared', 'runtime');
    expect(edgeShown(set('code'), noCode)).toBe(false);
    expect(edgeShown(set('declared', 'code'), noCode)).toBe(true);
    expect(edgeShown(set(), set())).toBe(true);
    expect(edgeShown(overlayMarks('undeclared'), set())).toBe(true);
    expect(edgeShown(overlayMarks('unused'), set('code'))).toBe(false);
  });
});

describe('runtime-only pairs', () => {
  it('keeps pairs seen at runtime with no declared, code or overlay edge behind them, once each', () => {
    const seen = [
      { from: 'a', to: 'b' },
      { from: 'a', to: 'c' },
      { from: 'a', to: 'c' },
      { from: 'c', to: 'c' },
      { from: 'b', to: 'a' },
    ];
    const known = [{ from: 'a', to: 'b' }];
    // a→b is known; a→c twice is one pair; a self-call is no edge; direction counts (b→a stays).
    expect(runtimeOnlyPairs(seen, known)).toEqual([
      { from: 'a', to: 'c' },
      { from: 'b', to: 'a' },
    ]);
    expect(runtimeOnlyPairs([], known)).toEqual([]);
  });
});
