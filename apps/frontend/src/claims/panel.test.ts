import { describe, expect, it } from 'vitest';

import type { CheckClaim } from '../api/types.js';
import { CLEAR_NEVER, FLOW_NOT_SELECTED, placeClaims, placementSummary, verdictSummary, type Placement } from '../chart/claims.js';
import {
  DRILL_LEVEL,
  HIDDEN_CARDS,
  NO_FILTER,
  ROLE_FILTER,
  evidenceLinks,
  filterClaims,
  hiddenFilterName,
  placementLinks,
  readFilter,
  showAction,
  verdictLinks,
} from './panel.js';

function claim(partial: Partial<CheckClaim> & Pick<CheckClaim, 'id' | 'kind' | 'from' | 'to'>): CheckClaim {
  return { component: partial.from, file: 'x', line: 1, label: partial.id, verdict: { state: 'proven' }, ...partial };
}

const claims: CheckClaim[] = [
  claim({ id: 'u1', kind: 'uses', from: 'a', to: 'b' }),
  claim({ id: 'u2', kind: 'uses', from: 'a/x', to: 'a/y', verdict: { state: 'open' } }),
  claim({ id: 'u3', kind: 'uses', from: 'c/deep', to: 'b', verdict: { state: 'violated' } }),
  claim({ id: 'n1', kind: 'never', from: 'a', to: 'b' }),
  claim({ id: 'f1', kind: 'flow_step', from: 'a', to: 'b', group: 'run', component: 'a' }),
  claim({ id: 't1', kind: 'transition', from: 'b', to: 'b', group: 'm' }),
];
const visible = ['a', 'b'];
const view = { visible, selectedFlow: '', hiddenFilter: DRILL_LEVEL };
const places = placeClaims(claims, view);

describe('filterClaims', () => {
  it('no filter keeps every claim once', () => {
    expect(filterClaims(claims, places, NO_FILTER)).toEqual(claims);
  });

  it('filters by verdict, kind, component and placement', () => {
    const ids = (f: Partial<typeof NO_FILTER>) => filterClaims(claims, places, { ...NO_FILTER, ...f }).map((c) => c.id);
    expect(ids({ verdict: 'open' })).toEqual(['u2']);
    expect(ids({ kind: 'never' })).toEqual(['n1']);
    expect(ids({ component: 'a' })).toEqual(['u1', 'n1', 'f1']);
    expect(ids({ placement: 'drawn' })).toEqual(['u1']);
    expect(ids({ placement: 'rolled' })).toEqual(['u2', 't1']);
    expect(ids({ placement: 'hidden' })).toEqual(['u3', 'n1', 'f1']);
    expect(ids({ placement: `hidden:${FLOW_NOT_SELECTED}` })).toEqual(['f1']);
  });

  it('the placement filters split the claims with no overlap', () => {
    const total = ['drawn', 'rolled', 'hidden'].reduce((n, p) => n + filterClaims(claims, places, { ...NO_FILTER, placement: p }).length, 0);
    expect(total).toBe(claims.length);
  });
});

describe('count links', () => {
  it('match the footer summaries', () => {
    expect(verdictLinks(claims).map((l) => l.text).join(' · ')).toBe(verdictSummary(claims));
    const { main, hidden } = placementLinks(places);
    const text = `${main.map((l) => l.text).join(' · ')} (${hidden.map((l) => l.text).join(', ')})`;
    expect(text).toBe(placementSummary(places));
  });

  it('each count equals the claims its filter shows', () => {
    const { main, hidden } = placementLinks(places);
    for (const link of [...verdictLinks(claims), ...main, ...hidden]) {
      const n = filterClaims(claims, places, { ...NO_FILTER, ...link.filter }).length;
      expect(link.text).toContain(String(n));
    }
  });
});

describe('readFilter', () => {
  it('reads stored filters and drops anything else', () => {
    expect(readFilter(JSON.stringify({ verdict: 'open', kind: 3 }))).toEqual({ ...NO_FILTER, verdict: 'open' });
    expect(readFilter('not json')).toEqual(NO_FILTER);
    expect(readFilter(null)).toEqual(NO_FILTER);
  });
});

describe('showAction', () => {
  const at = (id: string, place: Placement) => showAction(claims.find((c) => c.id === id)!, place, visible);

  it('selects a drawn edge or the card a claim rolled into', () => {
    expect(at('u1', places.get('u1')!)).toEqual({ kind: 'edge', from: 'a', to: 'b' });
    expect(at('t1', places.get('t1')!)).toEqual({ kind: 'card', folder: 'b' });
  });

  it('undoes the filter that hides a claim', () => {
    expect(at('f1', places.get('f1')!)).toEqual({ kind: 'flow', flow: 'a:run' });
    expect(at('n1', places.get('n1')!)).toEqual({ kind: 'boundary', folder: 'a' });
    expect(at('u3', { kind: 'hidden', filter: ROLE_FILTER })).toEqual({ kind: 'clear-role' });
    expect(at('u3', { kind: 'hidden', filter: HIDDEN_CARDS })).toEqual({ kind: 'unhide' });
    expect(at('u3', places.get('u3')!)).toEqual({ kind: 'root', folder: 'c/deep' });
  });

  it('Show on a hidden flow step makes it drawn', () => {
    const action = at('f1', places.get('f1')!);
    expect(action?.kind).toBe('flow');
    const after = placeClaims(claims, { ...view, selectedFlow: action?.kind === 'flow' ? action.flow : '' });
    expect(after.get('f1')).toEqual({ kind: 'drawn' });
  });

  it('Show on a clear never selects its card with boundaries on, which draws it', () => {
    const after = placeClaims(claims, { ...view, boundaryOf: 'a' });
    expect(places.get('n1')).toEqual({ kind: 'hidden', filter: CLEAR_NEVER });
    expect(after.get('n1')).toEqual({ kind: 'drawn' });
  });

  it('names the filter that hides cards', () => {
    expect(hiddenFilterName(true, true)).toBe(ROLE_FILTER);
    expect(hiddenFilterName(false, true)).toBe(HIDDEN_CARDS);
    expect(hiddenFilterName(false, false)).toBe(DRILL_LEVEL);
  });
});

describe('evidenceLinks', () => {
  it('counts the holds evidence and opens the holds claims of that verdict', () => {
    expect(evidenceLinks(undefined)).toEqual([]);
    expect(evidenceLinks({ passed: 0, failed: 0, notRun: 0 })).toEqual([]);
    expect(evidenceLinks({ passed: 2, failed: 1, notRun: 0 })).toEqual([
      { text: '2 passed', filter: { kind: 'holds', verdict: 'proven' } },
      { text: '1 failed', filter: { kind: 'holds', verdict: 'violated' } },
    ]);
  });
});
