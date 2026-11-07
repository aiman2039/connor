import { describe, expect, it } from 'vitest';
import { parseBang, planArg, splitArgv, todoMark, todoSummary } from './modeCommands.js';

describe('parseBang', () => {
  it('ignores lines without a leading !', () => {
    expect(parseBang('hello !x')).toBeNull();
  });
  it('splits a command like a shell, without one', () => {
    expect(parseBang("  !git log -n 2 --format='%h %s'")).toEqual({ kind: 'command', argv: ['git', 'log', '-n', '2', '--format=%h %s'] });
    expect(parseBang('!rg "a b" | wc')).toEqual({ kind: 'command', argv: ['rg', 'a b', '|', 'wc'] });
  });
  it('!! sends a message that starts with !', () => {
    expect(parseBang('!!important')).toEqual({ kind: 'message', text: '!important' });
  });
  it('reports an empty command and an open quote', () => {
    expect(parseBang('!')).toMatchObject({ kind: 'error' });
    expect(parseBang("!echo 'open")).toEqual({ kind: 'error', error: '`!`: a quote is not closed' });
  });
});

describe('splitArgv', () => {
  it('handles escapes and quotes', () => {
    expect(splitArgv('a\\ b "c \\"d\\"" \'e\\f\' ""')).toEqual(['a b', 'c "d"', 'e\\f', '']);
    expect(splitArgv('  ')).toEqual([]);
    expect(splitArgv('x\\')).toBeNull();
  });
});

describe('todo helpers', () => {
  it('counts done items and marks each status', () => {
    expect(
      todoSummary([
        { text: 'a', status: 'done' },
        { text: 'b', status: 'in_progress' },
        { text: 'c', status: 'pending' },
      ]),
    ).toBe('Todo 1/3');
    expect(['done', 'in_progress', 'pending'].map((s) => todoMark(s as 'done'))).toEqual(['✓', '◐', '○']);
  });
});

describe('planArg', () => {
  it('toggles, sets, or reports a bad argument', () => {
    expect(planArg(undefined, false)).toBe(true);
    expect(planArg('', true)).toBe(false);
    expect(planArg('ON', false)).toBe(true);
    expect(planArg('off', true)).toBe(false);
    expect(planArg('maybe', false)).toEqual({ error: '`/plan maybe`: use /plan [on|off]' });
  });
});
