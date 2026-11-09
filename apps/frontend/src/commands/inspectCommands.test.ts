import { describe, expect, it } from 'vitest';

import { ago, countLine, feedbackSubject, holdingComponent, mcpStateLabel, parseMcpArg, parseSpecArg, specTarget, type ComponentSummary } from './inspectCommands.js';

const component = (folder: string, specFile: string | null): ComponentSummary => ({ folder, title: null, oneLiner: null, specFile, fileFindings: 0 });

describe('parseMcpArg', () => {
  it('lists, restarts one server, or explains the usage', () => {
    expect(parseMcpArg(undefined)).toEqual({ kind: 'list' });
    expect(parseMcpArg('  ')).toEqual({ kind: 'list' });
    expect(parseMcpArg('restart docs')).toEqual({ kind: 'restart', name: 'docs' });
    expect(parseMcpArg('restart')).toHaveProperty('kind', 'error');
    expect(parseMcpArg('stop docs')).toHaveProperty('kind', 'error');
  });
});

describe('parseSpecArg', () => {
  it('takes a component, with or without `edit`', () => {
    expect(parseSpecArg(undefined)).toEqual({ component: null });
    expect(parseSpecArg('apps/cli')).toEqual({ component: 'apps/cli' });
    expect(parseSpecArg('edit')).toEqual({ component: null });
    expect(parseSpecArg('edit apps/cli')).toEqual({ component: 'apps/cli' });
  });
});

describe('holdingComponent', () => {
  it('is the deepest component that holds the scope', () => {
    const folders = ['apps', '.', 'apps/cli', 'apps/client'];
    expect(holdingComponent(folders, 'apps/cli/src/tui')).toBe('apps/cli');
    expect(holdingComponent(folders, 'apps/clix')).toBe('apps');
    expect(holdingComponent(folders, 'docs')).toBe('.');
    expect(holdingComponent(['apps'], 'docs')).toBe('.');
    expect(holdingComponent(folders, './apps/cli/')).toBe('apps/cli');
  });
});

describe('specTarget', () => {
  const list = [component('.', '.connor.md'), component('a', 'a/.connor.md'), component('b', null)];
  it('opens the scope component, or the named one', () => {
    expect(specTarget(list, 'a/x', null)).toEqual({ file: 'a/.connor.md', folder: 'a' });
    expect(specTarget(list, 'c', null)).toEqual({ file: '.connor.md', folder: '.' });
    expect(specTarget(list, 'a', '.')).toEqual({ file: '.connor.md', folder: '.' });
  });
  it('explains a missing component or spec file', () => {
    expect(specTarget(list, 'a', 'b')).toEqual({ error: 'Component `b` has no .connor.md.' });
    expect(specTarget(list, 'a', 'zzz')).toHaveProperty('error');
  });
});

describe('view text', () => {
  it('formats times, subjects, counts and states', () => {
    expect(ago(1_000, 13_500)).toBe('12s ago');
    expect(ago(0, 5 * 60_000)).toBe('5m ago');
    expect(ago(0, 3 * 3_600_000)).toBe('3h ago');
    expect(ago(0, 2 * 86_400_000)).toBe('2d ago');
    expect(ago(10_000, 0)).toBe('0s ago');
    expect(feedbackSubject({ kind: 'command', argv: ['cargo', 'test'] })).toBe('command cargo test');
    expect(feedbackSubject({ kind: 'write', path: 'b/x.rs', reason: 'fix' })).toBe('write b/x.rs');
    expect(feedbackSubject({ from: 'a', to: 'b', label: 'calls' })).toBe('a → b (calls)');
    expect(feedbackSubject({ title: 'Is it ok?', answer: 'yes' })).toBe('Is it ok?: yes');
    expect(feedbackSubject({ other: 'x'.repeat(200) }, 10)).toBe('{"other":"…');
    expect(countLine({ allow_once: 3, deny: 1 })).toBe('allow_once 3 · deny 1');
    expect(mcpStateLabel('stopped')).toContain('not started');
    expect(mcpStateLabel('failed')).toBe('failed');
  });
});
