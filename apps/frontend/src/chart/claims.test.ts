import { describe, expect, it } from 'vitest';

import type { CheckClaim, CheckDiagnostic, CheckException } from '../api/types.js';
import {
  CLEAR_NEVER,
  FLOW_NOT_SELECTED,
  boundaryCount,
  boundaryMarks,
  claimsOverlay,
  placeClaims,
  placementSummary,
  statementCounts,
  uncoveredEdges,
  verdictSummary,
} from './claims.js';

function claim(partial: Partial<CheckClaim> & Pick<CheckClaim, 'id' | 'kind' | 'from' | 'to'>): CheckClaim {
  return { component: partial.from, file: 'x', line: 1, label: partial.id, verdict: { state: 'proven' }, ...partial };
}

const excepted = { state: 'excepted' as const, reason: 'r' };
const claims: CheckClaim[] = [
  claim({ id: 'a|uses|b', kind: 'uses', from: 'a', to: 'b' }),
  claim({ id: 'a|uses|c', kind: 'uses', from: 'a', to: 'c', verdict: { state: 'open' } }),
  claim({ id: 'a|uses|d', kind: 'uses', from: 'a', to: 'd', verdict: excepted }),
  claim({ id: 'a|uses|e', kind: 'uses', from: 'a', to: 'e', verdict: { state: 'violated' } }),
  claim({ id: 'a|uses|f', kind: 'uses', from: 'a', to: 'f', verdict: { state: 'unchecked', why: 'x' } }),
  claim({ id: 'a|never|g', kind: 'never', from: 'a', to: 'g' }),
  claim({ id: 'a|never|h', kind: 'never', from: 'a', to: 'h', verdict: { state: 'unchecked', why: 'x' } }),
  claim({ id: 'a|flow|f|0', kind: 'flow_step', from: 'a', to: 'b', group: 'f', component: 'a' }),
  claim({ id: 'a|machine|m|i|go|d', kind: 'transition', from: 'a', to: 'a', group: 'm', component: 'a' }),
];
const visible = ['a', 'b', 'c', 'd', 'e', 'f', 'h'];
const diagnostics: CheckDiagnostic[] = [
  { file: 'a/.connor.md', line: 3, code: 'C0004', message: '', help: null, component: 'a', target: 'zz', stage: 3 } as CheckDiagnostic,
  { file: 'a/.connor.md', line: 4, code: 'C0010', message: '', help: null, component: 'a', target: 'h', stage: 3 } as CheckDiagnostic,
];
const exceptions: CheckException[] = [{ code: 'C0004', component: 'a', target: 'd', reason: 'r', file: 'a/x', line: 1 }];

describe('claimsOverlay', () => {
  it('only a proven claim draws as ok', () => {
    const edges = claimsOverlay(claims, [], [], visible);
    const status = (to: string) => edges.find((e) => e.to === to)?.status;
    expect(status('b')).toBe('ok');
    expect(status('c')).toBe('unused');
    expect(status('d')).toBe('excepted');
    expect(status('e')).toBe('invalid');
    expect(status('f')).toBe('unchecked');
  });

  it('draws an allowed C0004 as excepted and an undeclared one as undeclared', () => {
    const edges = claimsOverlay(claims.slice(0, 1), exceptions, diagnostics, [...visible, 'zz']);
    expect(edges.find((e) => e.to === 'zz')?.status).toBe('undeclared');
    expect(edges.find((e) => e.to === 'd')?.status).toBe('excepted');
    expect(edges.find((e) => e.to === 'h')?.status).toBe('forbidden');
    const layered = claimsOverlay([], [], [{ ...diagnostics[0]!, code: 'C0024', target: 'b' }], ['a', 'b']);
    expect(layered).toEqual([{ from: 'a', to: 'b', status: 'forbidden', pairs: ['a → b'], codes: ['C0024'] }]);
  });

  it('names the finding codes behind each status; every edge that is not ok or unchecked has one', () => {
    const cycles = [{ edges: [{ from: 'b', to: 'a' }] }];
    const edges = claimsOverlay(claims, exceptions, diagnostics, [...visible, 'zz'], cycles);
    const codes = (to: string) => edges.find((e) => e.to === to)?.codes;
    expect(codes('b')).toEqual([]);
    expect(codes('c')).toEqual(['C0005']);
    expect(codes('d')).toEqual(['C0004']);
    expect(codes('e')).toEqual(['C0003']);
    expect(codes('zz')).toEqual(['C0004']);
    expect(codes('h')).toEqual(['C0010']);
    expect(edges.find((e) => e.from === 'b' && e.to === 'a')?.codes).toEqual(['C0015']);
    for (const e of edges) if (e.status !== 'ok' && e.status !== 'unchecked') expect(e.codes.length, `${e.from}→${e.to}`).toBeGreaterThan(0);
  });

  it('keeps the code edges the overlay does not cover', () => {
    const folderOf = (id: string) => id;
    const kept = uncoveredEdges(
      [
        { from: 'a', to: 'b', kind: 'data-flow' },
        { from: 'a', to: 'x', kind: 'data-flow' },
        { from: 'a', to: 'b', kind: 'contains' },
      ],
      [{ from: 'a', to: 'b' }],
      folderOf,
    );
    expect(kept).toEqual([
      { from: 'a', to: 'x', kind: 'data-flow' },
      { from: 'a', to: 'b', kind: 'contains' },
    ]);
  });
});

describe('boundaryMarks', () => {
  const nevers: CheckClaim[] = [
    claim({ id: 's|never|x', kind: 'never', from: 's', to: 'x' }),
    claim({ id: 's|never|y', kind: 'never', from: 's', to: 'y', direct: true }),
    // Two claims roll into `z`: one is not direct, so the mark is not direct.
    claim({ id: 's|never|z/1', kind: 'never', from: 's', to: 'z/1', direct: true }),
    claim({ id: 's|never|z/2', kind: 'never', from: 's', to: 'z/2' }),
    claim({ id: 's|never|w', kind: 'never', from: 's', to: 'w', verdict: { state: 'violated' } }),
    claim({ id: 's|never|hidden', kind: 'never', from: 's', to: 'hidden' }),
    claim({ id: 'u|never|s', kind: 'never', from: 'u', to: 's' }),
    claim({ id: 's|uses|v', kind: 'uses', from: 's', to: 'v' }),
  ];
  const shown = ['s', 'x', 'y', 'z', 'w', 'u', 'v'];

  it('marks the cards the selected card never reaches, and the cards that never reach it', () => {
    expect(boundaryMarks(nevers, 's', shown)).toEqual({
      forbidden: [
        { folder: 'x', direct: false },
        { folder: 'y', direct: true },
        { folder: 'z', direct: false },
      ],
      forbiddenFor: ['u'],
    });
    expect(boundaryMarks(nevers, 'x', shown)).toEqual({ forbidden: [], forbiddenFor: ['s'] });
  });

  it('marks nothing without a selection, and counts the proven rules instead', () => {
    expect(boundaryMarks(nevers, null, shown)).toEqual({ forbidden: [], forbiddenFor: [] });
    expect(boundaryCount(nevers, shown)).toBe(5);
  });
});

describe('placeClaims', () => {
  it('gives every claim one place, and a drawn claim has an overlay edge', () => {
    const view = { visible, selectedFlow: 'a:f', hiddenFilter: 'drill level' };
    const placements = placeClaims(claims, view);
    expect(placements.size).toBe(claims.length);
    for (const c of claims) {
      const place = placements.get(c.id)!;
      expect(place, c.id).toBeDefined();
      expect(['drawn', 'rolled', 'hidden']).toContain(place.kind);
      if (place.kind === 'hidden') expect(place.filter.length).toBeGreaterThan(0);
      if (place.kind === 'drawn' && c.kind === 'uses') {
        const edges = claimsOverlay(claims, [], [], visible);
        expect(edges.some((e) => e.from === c.from && e.to === c.to), c.id).toBe(true);
      }
    }
    expect(placements.get('a|uses|b')).toEqual({ kind: 'drawn' });
    expect(placements.get('a|never|g')).toEqual({ kind: 'hidden', filter: CLEAR_NEVER });
    expect(placements.get('a|machine|m|i|go|d')).toEqual({ kind: 'rolled', into: 'a' });
    expect(placements.get('a|flow|f|0')).toEqual({ kind: 'drawn' });
    expect(placementSummary(placements)).toBe('drawn 7 · rolled 1 · hidden 1 (1 never not reached)');
  });

  it('names the filter that hides a flow step or a claim outside the view', () => {
    const placements = placeClaims(claims, { visible: ['a'], selectedFlow: '', hiddenFilter: 'drill level' });
    expect(placements.get('a|flow|f|0')).toEqual({ kind: 'hidden', filter: FLOW_NOT_SELECTED });
    expect(placements.get('a|uses|b')).toEqual({ kind: 'hidden', filter: 'drill level' });
    expect(placements.size).toBe(claims.length);
  });

  it('draws the proven never claims of the selected card when boundaries are on', () => {
    const view = { visible, selectedFlow: 'a:f', hiddenFilter: 'drill level' };
    const nevers = [...claims, claim({ id: 'b|never|a', kind: 'never', from: 'b', to: 'a' })];
    const placements = placeClaims(nevers, { ...view, visible: [...visible, 'g'], boundaryOf: 'a' });
    expect(placements.get('a|never|g')).toEqual({ kind: 'drawn' });
    expect(placements.get('b|never|a')).toEqual({ kind: 'drawn' });
    // Another card selected: the claim is not marked, so it stays hidden.
    const other = placeClaims(nevers, { ...view, visible: [...visible, 'g'], boundaryOf: 'c' });
    expect(other.get('a|never|g')).toEqual({ kind: 'hidden', filter: CLEAR_NEVER });
  });

  it('counts verdict states', () => {
    expect(verdictSummary(claims)).toBe('4 proven · 1 violated · 1 open · 1 excepted · 2 unchecked');
  });
});

describe('statements', () => {
  const statements: CheckClaim[] = [
    claim({ id: 'a|holds|1', kind: 'holds', from: 'a', to: 'a', line: 4, label: 'holds "x"' }),
    claim({ id: 'a|holds|2', kind: 'holds', from: 'a', to: 'a', line: 2, verdict: { state: 'unchecked', why: 'evidence not run' } }),
    claim({ id: 'a|holds|3', kind: 'holds', from: 'a', to: 'a', line: 6, verdict: { state: 'violated' } }),
    claim({ id: 'a|holds|4', kind: 'unverified', from: 'a', to: 'a', line: 8, verdict: { state: 'unchecked', why: 'needs a recording' } }),
    claim({ id: 'a/b|holds|1', kind: 'holds', from: 'a/b', to: 'a/b' }),
  ];

  it('counts holds per component, not rolled up, and leaves unverified out', () => {
    const counts = statementCounts([...claims, ...statements]);
    expect(counts.get('a')).toEqual({ proven: 1, violated: 1, total: 3 });
    expect(counts.get('a/b')).toEqual({ proven: 1, violated: 0, total: 1 });
    expect(counts.has('b')).toBe(false);
    expect(statementCounts(statements, false).size).toBe(0);
    expect(statementCounts(undefined).size).toBe(0);
  });

  it('rolls a statement into its card', () => {
    const places = placeClaims(statements, { visible: ['a'], selectedFlow: '', hiddenFilter: 'drill' });
    expect(places.get('a|holds|1')).toEqual({ kind: 'rolled', into: 'a' });
  });
});
