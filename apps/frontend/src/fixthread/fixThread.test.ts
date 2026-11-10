import { describe, expect, it } from 'vitest';

import type { AgentThreadHeader, CheckClaim, CheckDiagnostic } from '../api/types.js';
import { canFix, claimGoal, claimNeedsFix, fixContext, fixEnds, openThreadFor } from './fixThread.js';

const finding = (code: string, component: string | null, target: string | null = null): CheckDiagnostic => ({
  file: `${component ?? 'x'}/src/lib.rs`,
  line: 7,
  code,
  message: `${code} message\nsecond line`,
  help: 'do this',
  component,
  target,
});

const claim = (kind: CheckClaim['kind'], label: string, state: CheckClaim['verdict']['state']): CheckClaim =>
  ({
    id: label,
    component: 'apps/backend/src/check',
    kind,
    file: 'apps/backend/src/check/.connor.md',
    line: 12,
    from: 'apps/backend/src/check',
    to: 'apps/backend/src/llm',
    label,
    verdict: state === 'excepted' ? { state, reason: 'r' } : state === 'unchecked' ? { state, why: 'w' } : { state },
  }) as CheckClaim;

describe('fixEnds', () => {
  it('scopes a C0004 thread to the component, with the finding as the goal', () => {
    expect(fixEnds(finding('C0004', 'apps/cli', 'apps/backend'))).toEqual([
      {
        scope: 'apps/cli',
        goal: 'Remove the undeclared use of apps/backend from apps/cli (C0004)',
        rule: 'the rule stays; to keep the use, declare `uses apps/backend` instead',
      },
    ]);
    expect(fixEnds(finding('C0010', 'check', 'llm'))[0]!.goal).toBe('Remove the call from check to llm (C0010)');
  });

  it('offers both ends where either side can change, and names the rule each changes', () => {
    const ends = fixEnds(finding('C0019', 'a', 'b'));
    expect(ends.map((e) => [e.scope, e.rule])).toEqual([
      ['a', 'keeps the `expose` list of b'],
      ['b', 'changes the `expose` list of b'],
    ]);
    expect(fixEnds(finding('C0024', 'infra', 'app')).map((e) => e.scope)).toEqual(['infra', 'app']);
  });

  it('keeps other findings to one line, and never offers approval to an agent', () => {
    expect(fixEnds(finding('C0031', 'a'))).toEqual([{ scope: 'a', goal: 'Fix C0031 in a: C0031 message', rule: 'the rule stays' }]);
    expect(fixEnds(finding('C0027', 'a'))).toEqual([]);
    expect(canFix(finding('C0028', 'a'))).toBe(false);
    expect(canFix(finding('C0001', null))).toBe(false);
    expect(canFix(finding('C0004', 'a', 'b'))).toBe(true);
  });
});

describe('claims', () => {
  it('asks for a test for a statement that is not proven', () => {
    expect(claimNeedsFix(claim('unverified', 'unverified "later"', 'unchecked'))).toBe(true);
    expect(claimNeedsFix(claim('holds', 'holds "ok"', 'violated'))).toBe(true);
    expect(claimNeedsFix(claim('holds', 'holds "ok"', 'proven'))).toBe(false);
    expect(claimNeedsFix(claim('uses', 'uses llm', 'open'))).toBe(true);
    expect(claimNeedsFix(claim('uses', 'uses llm', 'proven'))).toBe(false);
    expect(claimNeedsFix(claim('never', 'never llm', 'excepted'))).toBe(false);
    expect(claimGoal(claim('unverified', 'unverified "a dry run writes nothing"', 'unchecked'))).toBe('Write a test that proves "a dry run writes nothing"');
    expect(claimGoal(claim('uses', 'uses llm', 'open'))).toBe('Make `uses llm` hold in apps/backend/src/check');
  });
});

describe('fixContext', () => {
  it('holds the finding, the witness path and the explain text', () => {
    const c = {
      ...claim('flow_step', 'a -> b', 'violated'),
      detail: 'no call',
      witness: [{ fromName: 'run', to: 'x', toName: 'go', file: 'a/src/lib.rs', line: 3 }],
    };
    const text = fixContext({ finding: finding('C0004', 'a', 'b'), claim: c, rule: 'keeps the layers', explain: 'C0004: explained\n' });
    expect(text).toBe(
      [
        'Finding C0004 at a/src/lib.rs:7: C0004 message\nsecond line',
        'Help: do this',
        'Claim `a -> b` (violated) at apps/backend/src/check/.connor.md:12',
        'Detail: no call',
        'Witness path:',
        '- run -> go at a/src/lib.rs:3',
        'This fix keeps the layers.',
        '',
        'C0004: explained',
      ].join('\n'),
    );
  });
});

describe('openThreadFor', () => {
  const header = (id: string, goal: string, archived = false): AgentThreadHeader => ({ id, goal, provider: 'p', model: 'm', created_ms: 0, archived });
  it('finds the open thread of a goal, so a second one is not started', () => {
    const goal = 'Remove the call from check to llm (C0010)';
    expect(openThreadFor([header('t1', goal, true), header('t2', 'other')], goal)).toBeNull();
    expect(openThreadFor([header('t1', goal, true), header('t3', goal)], goal)?.id).toBe('t3');
  });
});
