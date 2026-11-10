import { describe, expect, it } from 'vitest';

import type { CheckDiagnostic } from '../api/types.js';
import { OVERLAY_STYLE, type OverlayStatus } from '../chart/claims.js';
import { edgeFindings } from './findingCodes.js';
import { chartLegend, legendRows, type LegendInputs } from './legend.js';

const off: LegendInputs = { check: null, flow: null, compare: null, runtime: null, thread: null, code: false, proposals: 0, upward: 0 };

describe('chartLegend', () => {
  it('lists exactly the statuses of the edges given to it, in table order', () => {
    const statuses: OverlayStatus[] = ['forbidden', 'ok', 'unused', 'ok'];
    const groups = chartLegend({ ...off, check: statuses.map((status) => ({ status })) });
    expect(groups).toHaveLength(1);
    expect(groups[0]!.title).toBe('Check');
    expect(groups[0]!.rows.map((r) => r.key)).toEqual(['ok', 'unused', 'forbidden']);
    expect(groups[0]!.rows[0]!.label).toBe(OVERLAY_STYLE.ok.label);
  });

  it('shows no group for an overlay that is off or draws nothing', () => {
    expect(chartLegend(off)).toEqual([]);
    expect(chartLegend({ ...off, check: [], flow: [] })).toEqual([]);
  });

  it('has one group per overlay that draws something', () => {
    const groups = chartLegend({
      ...off,
      flow: [{ verdict: 'open' }],
      compare: [{ change: 'removed' }],
      runtime: [{ undeclared: [] }, { undeclared: ['b'] }],
      thread: [{ kind: 'request' }],
      code: true,
      proposals: 1,
      upward: 2,
      uncounted: 3,
    });
    expect(groups.map((g) => [g.title, g.rows.map((r) => r.key)])).toEqual([
      ['Flow', ['open']],
      ['Compare', ['removed']],
      ['Runtime', ['seen', 'undeclared']],
      ['Thread', ['request']],
      ['Code', ['out', 'in', 'other']],
      ['Other', ['uncounted', 'proposed', 'upward']],
    ]);
  });

  it('gives every status a label', () => {
    expect(legendRows(OVERLAY_STYLE, Object.keys(OVERLAY_STYLE) as OverlayStatus[]).every((r) => r.label.length > 0)).toBe(true);
  });
});

describe('edgeFindings', () => {
  const diag = (code: string, component: string, target: string | null): CheckDiagnostic => ({
    file: `${component}/.connor.md`,
    line: 1,
    code,
    message: `${code} ${component}`,
    help: null,
    component,
    target,
  });

  it('matches each code with the diagnostics of the edge pairs', () => {
    const diagnostics = [diag('C0004', 'a', 'b'), diag('C0004', 'a', 'c'), diag('C0015', 'a', 'cycle-1'), diag('C0015', 'x', 'cycle-2')];
    const found = edgeFindings({ codes: ['C0004', 'C0015', 'C0005'], pairs: ['a → b'] }, diagnostics);
    expect(found.map((f) => [f.code, f.diagnostics.map((d) => d.message)])).toEqual([
      ['C0004', ['C0004 a']],
      ['C0015', ['C0015 a']],
      ['C0005', []],
    ]);
  });
});
