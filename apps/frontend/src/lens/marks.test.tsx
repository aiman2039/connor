import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { EdgeMark, FlowEdge } from '../api/types.js';
import { EdgeMarks } from './EdgeMarks.js';
import { MARK_STYLE, markGap, markKeys, pairMarks, runtimePairs } from './marks.js';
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
