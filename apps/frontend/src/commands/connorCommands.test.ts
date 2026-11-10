import { describe, expect, it } from 'vitest';

import { checkUrl, findingLocation, indexNote, pickGrant, requestHeadline, splitAction, stepIndex, type ScopeGrant } from './connorCommands.js';

describe('connor command helpers', () => {
  it('splits a sub-command from its argument', () => {
    expect(splitAction(undefined)).toEqual({ action: null, rest: '' });
    expect(splitAction('  ')).toEqual({ action: null, rest: '' });
    expect(splitAction('accept')).toEqual({ action: 'accept', rest: '' });
    expect(splitAction('revoke  cargo test -p x ')).toEqual({ action: 'revoke', rest: 'cargo test -p x' });
  });

  it('checks the named component, else the scope', () => {
    expect(checkUrl('apps/cli/src')).toBe('/api/check?scope=apps%2Fcli%2Fsrc');
    expect(checkUrl('.', 'apps/backend')).toBe('/api/check?component=apps%2Fbackend');
    expect(checkUrl('a', ' ')).toBe('/api/check?scope=a');
    expect(checkUrl('a', undefined, 't 1')).toBe('/api/check?scope=a&thread=t%201');
    expect(checkUrl('.', 'apps/backend', 't1')).toBe('/api/check?component=apps%2Fbackend&thread=t1');
  });

  it('formats finding locations and stale index notes', () => {
    expect(findingLocation({ file: 'a/.connor.md', line: 4 })).toBe('a/.connor.md:4');
    expect(findingLocation({ file: 'a/Cargo.toml', line: null })).toBe('a/Cargo.toml');
    expect(indexNote(undefined)).toBeNull();
    expect(indexNote([{ indexer: 'rust', stale: false }])).toBeNull();
    expect(indexNote([{ indexer: 'rust', stale: true }, { indexer: 'ts apps/frontend', rebuilding: true }])).toContain('(rust, ts apps/frontend)');
  });

  it('picks grants by number, label or value', () => {
    const grants: ScopeGrant[] = [
      { kind: 'path', value: 'b', label: 'b' },
      { kind: 'command', value: '["make","test"]', label: 'make test' },
    ];
    expect(pickGrant(grants, '2')).toBe(grants[1]);
    expect(pickGrant(grants, 'make test')).toBe(grants[1]);
    expect(pickGrant(grants, '["make","test"]')).toBe(grants[1]);
    expect(pickGrant(grants, ' b ')).toBe(grants[0]);
    expect(pickGrant(grants, '0')).toBeNull();
    expect(pickGrant(grants, '3')).toBeNull();
    expect(pickGrant(grants, 'nope')).toBeNull();
  });

  it('shows the first title line and clamps list moves', () => {
    expect(requestHeadline({ title: 'Add y\nmore' })).toBe('Add y');
    expect(stepIndex(0, -1, 3)).toBe(0);
    expect(stepIndex(1, 5, 3)).toBe(2);
    expect(stepIndex(4, 1, 0)).toBe(0);
  });
});
