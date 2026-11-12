import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { Approval, PermissionsView } from '../api/generated.js';
import { PermissionsSection } from './PermissionsSection.js';
import { matchOf, modeSourceText, moveRule, replaceRule, ruleMatchFor, ruleProblem, withRule } from './permissions.js';

const view = (more: Partial<PermissionsView> = {}): PermissionsView => ({
  mode: 'auto',
  modeSource: 'default',
  modeDetail: 'built-in',
  modeOverridden: null,
  rules: [
    { match: 'git push', action: 'deny' },
    { match: 'npm test', action: 'allow' },
  ],
  builtinAsk: ['npm install', 'npm i', 'npm ci', 'pip install'],
  file: '/home/me/.connor/permissions.jsonc',
  error: null,
  ...more,
});

const command = (argv: string[]): Approval => ({ kind: 'command', argv });

describe('permissions', () => {
  it('saves a rule only for a single command, quoted word by word', () => {
    expect(ruleMatchFor(command(['cargo', 'test', '-p', 'connor-cli']))).toBe('cargo test -p connor-cli');
    expect(ruleMatchFor(command(['rg', 'a b', "it's"]))).toBe(`rg 'a b' 'it'"'"'s'`);
    expect(ruleMatchFor(command(['cargo', 'test', '&&', 'rm', 'x']))).toBeNull();
    expect(ruleMatchFor(command([]))).toBeNull();
    expect(ruleMatchFor({ kind: 'write', path: 'a', reason: 'r' })).toBeNull();
    expect(matchOf(['echo', '$HOME'])).toBe(`echo '$HOME'`);
  });

  it('puts a new rule first and drops an older one for the same command', () => {
    const rules = view().rules;
    expect(withRule(rules, { match: ' npm test ', action: 'deny' })).toEqual([
      { match: 'npm test', action: 'deny' },
      { match: 'git push', action: 'deny' },
    ]);
  });

  it('moves, replaces and removes rules by position', () => {
    const rules = view().rules;
    expect(moveRule(rules, 1, -1).map((r) => r.match)).toEqual(['npm test', 'git push']);
    expect(moveRule(rules, 0, -1)).toEqual(rules);
    expect(moveRule(rules, 1, 1)).toEqual(rules);
    expect(replaceRule(rules, 0, { match: 'git push', action: 'ask' })[0].action).toBe('ask');
    expect(replaceRule(rules, 0, null)).toEqual([rules[1]]);
  });

  it('refuses an empty rule, an open quote and a duplicate', () => {
    const rules = view().rules;
    expect(ruleProblem(rules, '  ', null)).toMatch(/Type a command/);
    expect(ruleProblem(rules, "git 'x", null)).toMatch(/quote/);
    expect(ruleProblem(rules, 'git push', null)).toMatch(/already/);
    expect(ruleProblem(rules, 'git push', 0)).toBeNull();
    expect(ruleProblem(rules, 'make', null)).toBeNull();
  });

  it('shows the default, its source, what always asks, the rules and the grants', () => {
    const grants = { scope: 'a', baseScope: null, chain: [], writable: [], grants: [{ kind: 'command' as const, value: '["make"]', label: 'make' }] };
    const html = renderToStaticMarkup(
      <PermissionsSection
        initial={view({ mode: 'ask', modeSource: 'env', modeDetail: 'CONNOR_PERMISSIONS', modeOverridden: 'set by the variable' })}
        initialGrants={grants}
      />,
    );
    expect(html).toContain('Run without asking');
    expect(html).toContain('Ask me first');
    expect(html).toContain('Set by CONNOR_PERMISSIONS');
    expect(html).toContain('does not apply now');
    expect(html).toContain('always ask');
    expect(html).toContain('git push');
    expect(html).toContain('Never run');
    expect(html).toContain('Add rule');
    expect(html).toContain('Revoke');
    expect(html).toContain('/home/me/.connor/permissions.jsonc');
    expect(modeSourceText(view({ modeSource: 'file' }))).toBe('Saved here.');
  });
});
