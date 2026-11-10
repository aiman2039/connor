import { describe, expect, it } from 'vitest';

import type { CheckClaim, CheckDiagnostic, CheckException } from '../api/types.js';
import { CLEAR_NEVER, FLOW_NOT_SELECTED, claimsOverlay, placeClaims, placementSummary, uncoveredEdges, verdictSummary } from './claims.js';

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
    expect(layered).toEqual([{ from: 'a', to: 'b', status: 'forbidden', pairs: ['a → b'] }]);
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

  it('counts verdict states', () => {
    expect(verdictSummary(claims)).toBe('4 proven · 1 violated · 1 open · 1 excepted · 2 unchecked');
  });
});
