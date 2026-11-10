import { describe, expect, it } from 'vitest';

import { canShowViolation, countedPairs, isCountedEdge, isUncounted, UNCOUNTED_CLASS } from './counted.js';

const edge = (from: string, to: string, kind: string, inferred = false) => ({ from, to, kind, inferred });

describe('counted edges', () => {
  it('counts resolved code and manifest edges only', () => {
    expect(isCountedEdge(edge('a', 'b', 'data-flow'))).toBe(true);
    expect(isCountedEdge(edge('a', 'b', 'dependency'))).toBe(true);
    // An HTTP path match, an approved model edge (`serves`): data-flow, but inferred.
    expect(isCountedEdge(edge('a', 'b', 'data-flow', true))).toBe(false);
    expect(isCountedEdge(edge('a', 'b', 'call-import', true))).toBe(false);
    expect(isCountedEdge(edge('a', 'b', 'call-import'))).toBe(false);
    expect(isCountedEdge(edge('a', 'b', 'proposed', true))).toBe(false);
  });

  it('a pair with one counted edge is counted; containment and uses are never faint', () => {
    const counted = countedPairs([edge('a', 'b', 'data-flow'), edge('a', 'b', 'data-flow', true), edge('backend', 'frontend', 'data-flow', true)]);
    expect([...counted]).toEqual(['a→b']);
    expect(isUncounted(edge('a', 'b', 'data-flow', true), counted)).toBe(false);
    expect(isUncounted(edge('backend', 'frontend', 'data-flow', true), counted)).toBe(true);
    expect(isUncounted(edge('a', 'c', 'contains'), counted)).toBe(false);
    expect(isUncounted(edge('a', 'c', 'uses'), counted)).toBe(false);
  });

  it('uncounted edges and proposals cannot show a violation', () => {
    expect(canShowViolation({ className: `edge-faint ${UNCOUNTED_CLASS}` })).toBe(false);
    expect(canShowViolation({ className: 'proposal-edge' })).toBe(false);
    expect(canShowViolation({ className: 'edge-faint' })).toBe(true);
    expect(canShowViolation({ className: 'overlay-edge overlay-forbidden' })).toBe(true);
    expect(canShowViolation({})).toBe(true);
  });
});
