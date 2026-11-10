import { describe, expect, it } from 'vitest';

import type { CheckClaim, CheckException } from '../api/types.js';
import { claimNote, tierTitle } from './ClaimList.js';
import { claimsForCard, claimsForEdge } from './select.js';

function claim(partial: Partial<CheckClaim> & Pick<CheckClaim, 'id' | 'kind' | 'from' | 'to'>): CheckClaim {
  return { component: partial.from, file: `${partial.from}/.connor.md`, line: 1, label: partial.id, verdict: { state: 'proven' }, ...partial };
}

const claims: CheckClaim[] = [
  claim({ id: 'f2', kind: 'flow_step', from: 'a/x', to: 'b', group: 'zeta', component: 'a', label: 'zeta: a/x.f -> b.g' }),
  claim({ id: 't1', kind: 'transition', from: 'a', to: 'a', group: 'm', label: 'm: i -> d on go' }),
  claim({ id: 'n1', kind: 'never', from: 'a', to: 'c', label: 'never c' }),
  claim({ id: 'e1', kind: 'expose', from: 'a', to: 'a', label: 'expose run, Config', verdict: { state: 'violated' } }),
  claim({ id: 'u2', kind: 'uses', from: 'a', to: 'c', label: 'uses c', verdict: { state: 'excepted', reason: 'migration' } }),
  claim({ id: 'u1', kind: 'uses', from: 'a', to: 'b', label: 'uses b' }),
  claim({ id: 'f1', kind: 'flow_step', from: 'a', to: 'b/y', group: 'alpha', component: 'a', label: 'alpha: a.f -> b/y.g' }),
  claim({ id: 'i1', kind: 'uses', from: 'a/x', to: 'b', label: 'uses b' }),
  claim({ id: 'o1', kind: 'uses', from: 'b', to: 'a', label: 'uses a' }),
  claim({ id: 'ab', kind: 'uses', from: 'ab', to: 'b', label: 'uses b' }),
];

describe('claimsForCard', () => {
  it('lists the claims of the component and of the components inside it, in a fixed order', () => {
    const groups = claimsForCard(claims, 'a');
    expect(groups.map((g) => g.title)).toEqual(['uses', 'never', 'expose', 'flow alpha', 'flow zeta', 'machine m']);
    expect(groups[0]!.claims.map((c) => c.id)).toEqual(['u1', 'i1', 'u2']);
    // `ab` is not inside `a`, and `b`'s claims are not `a`'s.
    const ids = groups.flatMap((g) => g.claims.map((c) => c.id));
    expect(ids).not.toContain('ab');
    expect(ids).not.toContain('o1');
    expect(ids).toHaveLength(8);
  });

  it('puts statements after the structural rules: holds, then unverified', () => {
    const statements = [
      claim({ id: 's2', kind: 'unverified', from: 'a', to: 'a', label: 'unverified "y"', verdict: { state: 'unchecked', why: 'needs a recording' } }),
      claim({ id: 's1', kind: 'holds', from: 'a', to: 'a', label: 'holds "x"', verdict: { state: 'unchecked', why: 'evidence not run' } }),
    ];
    const groups = claimsForCard([...claims, ...statements], 'a');
    expect(groups.slice(-2).map((g) => [g.title, g.claims.map((c) => c.id)])).toEqual([
      ['holds', ['s1']],
      ['unverified', ['s2']],
    ]);
    expect(claimNote(statements[0]!)).toBe('needs a recording');
  });

  it('lists forbid rules after the machines and before the statements', () => {
    const rules = [
      claim({ id: 'h1', kind: 'holds', from: 'a', to: 'a', label: 'holds "x"' }),
      claim({ id: 'z1', kind: 'forbid', from: 'a', to: 'a', label: 'forbid panic', verdict: { state: 'violated' }, detail: 'a/lib.rs:2 `forbid panic`: `.unwrap()` in non-test code' }),
    ];
    const groups = claimsForCard([...claims, ...rules], 'a');
    expect(groups.slice(-3).map((g) => g.title)).toEqual(['machine m', 'forbid', 'holds']);
    expect(claimNote(rules[1]!)).toContain('a/lib.rs:2');
  });

  it('the root card lists every claim once', () => {
    expect(claimsForCard(claims, '.').flatMap((g) => g.claims)).toHaveLength(claims.length);
  });
});

describe('claimsForEdge', () => {
  const exceptions: CheckException[] = [
    { code: 'C0004', component: 'a/x', target: 'b/z', reason: 'temporary', file: 'a/x/lib.rs', line: 3 },
    { code: 'C0005', component: 'a', target: 'c', reason: 'migration', file: 'a/.connor.md', line: 2 },
    { code: 'C0004', component: 'b', target: 'a', reason: 'other way', file: 'b/lib.rs', line: 1 },
  ];

  it('rolls the claim ends up to the visible ends of the edge', () => {
    const rules = claimsForEdge(claims, exceptions, { from: 'a', to: 'b' }, ['a', 'b', 'c', 'ab']);
    const ids = rules.groups.flatMap((g) => g.claims.map((c) => c.id));
    expect(ids.sort()).toEqual(['f1', 'f2', 'i1', 'u1']);
    // The allowed undeclared use has no claim of its own, so it is listed beside them.
    expect(rules.exceptions.map((e) => e.reason)).toEqual(['temporary']);
  });

  it('does not list an exception that a claim already shows as excepted', () => {
    const rules = claimsForEdge(claims, exceptions, { from: 'a', to: 'c' }, ['a', 'b', 'c']);
    expect(rules.groups.flatMap((g) => g.claims.map((c) => c.id)).sort()).toEqual(['n1', 'u2']);
    expect(rules.exceptions).toEqual([]);
  });

  it('keeps the two directions apart', () => {
    const rules = claimsForEdge(claims, exceptions, { from: 'b', to: 'a' }, ['a', 'b']);
    expect(rules.groups.flatMap((g) => g.claims.map((c) => c.id))).toEqual(['o1']);
    expect(rules.exceptions.map((e) => e.reason)).toEqual(['other way']);
  });
});

describe('tierTitle', () => {
  it('names the evidence tier of a holds claim', () => {
    expect(tierTitle({ tier: 'example' })).toContain('example');
    expect(tierTitle({ tier: 'property' })).toContain('fast-check');
    expect(tierTitle({ tier: 'proof' })).toContain('Kani');
    expect(tierTitle({})).toBe('');
  });
});

describe('claimNote', () => {
  it('shows the reason, the why, else the detail', () => {
    expect(claimNote({ verdict: { state: 'excepted', reason: 'migration' }, detail: 'msg' })).toBe('allowed: migration');
    const ending = { state: 'excepted' as const, reason: 'migration', until: '2027-01-31', issue: '#12' };
    expect(claimNote({ verdict: ending })).toBe('allowed: migration (until 2027-01-31, issue #12)');
    expect(claimNote({ verdict: { ...ending, issue: undefined } })).toBe('allowed: migration (until 2027-01-31)');
    expect(claimNote({ verdict: { state: 'unchecked', why: 'stage 3 did not run' } })).toBe('stage 3 did not run');
    expect(claimNote({ verdict: { state: 'open' }, detail: 'not used' })).toBe('not used');
    expect(claimNote({ verdict: { state: 'proven' } })).toBe('');
    // The witness row shows a proven claim's evidence.
    const hop = { to: 'b::g', toName: 'g', file: 'a/lib.rs', line: 3 };
    expect(claimNote({ verdict: { state: 'proven' }, detail: 'a/lib.rs:3 calls', witness: [hop] })).toBe('');
  });
});
