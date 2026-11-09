import { describe, expect, it } from 'vitest';

import {
  commandBlocked,
  commandUsage,
  completeCommands,
  completion,
  editDistance,
  groupCommands,
  moveSelection,
  needsArgs,
  nextToken,
  paletteMatches,
  parseCommandLine,
  popupQuery,
  suggestCommand,
} from './commands.js';
import type { CommandCatalog, CommandSpec } from '../api/types.js';

function spec(name: string, extra: Partial<CommandSpec> = {}): CommandSpec {
  return {
    name,
    aliases: [],
    args: [],
    summary: `${name} summary`,
    details: '',
    group: 'thread',
    surfaces: { tui: true, web: true },
    needsThread: false,
    readOnly: false,
    ...extra,
  };
}

// The same shape as the thread group served by GET /api/commands.
const commands: CommandSpec[] = [
  spec('help', { args: [{ name: 'command', kind: 'command', required: false }], readOnly: true, summary: 'List commands, or show one command' }),
  spec('new', { args: [{ name: 'goal', kind: 'text', required: false }], summary: 'Start a new thread in the current scope' }),
  spec('fork', { needsThread: true, summary: 'Fork this thread after its last finished reply' }),
  spec('clear', { readOnly: true, summary: 'Clear the visible transcript (history is kept)' }),
  spec('threads', { aliases: ['resume'], readOnly: true }),
  spec('quit', { aliases: ['exit'], surfaces: { tui: true, web: false }, readOnly: true }),
  spec('diff', { group: 'worktree', args: [{ name: 'path', kind: 'path', required: true }] }),
];
const catalog: CommandCatalog = {
  groups: [
    { id: 'thread', label: 'Thread' },
    { id: 'model', label: 'Model' },
    { id: 'worktree', label: 'Worktree' },
  ],
  commands,
};

const names = (list: CommandSpec[]) => list.map((c) => c.name);

describe('parseCommandLine', () => {
  it('passes plain text and the // escape through as messages', () => {
    expect(parseCommandLine('fix /help docs', commands)).toEqual({ kind: 'message', text: 'fix /help docs' });
    expect(parseCommandLine('//etc is a folder', commands)).toEqual({ kind: 'message', text: '/etc is a folder' });
  });

  it('parses names, aliases, quotes and a free-text last argument', () => {
    const line = parseCommandLine("/new fix the parser's bug", commands);
    expect(line.kind === 'command' && line.command.spec.name).toBe('new');
    expect(line.kind === 'command' && line.command.args).toEqual(["fix the parser's bug"]);
    const quoted = parseCommandLine('  /NEW "a goal"  ', commands);
    expect(quoted.kind === 'command' && quoted.command.args).toEqual(['a goal']);
    const alias = parseCommandLine('/resume', commands);
    expect(alias.kind === 'command' && alias.command.spec.name).toBe('threads');
  });

  it('reports unknown commands with a suggestion, wrong surfaces and bad arguments', () => {
    expect(parseCommandLine('/hepl', commands)).toEqual({ kind: 'error', error: 'Unknown command `/hepl`; did you mean `/help`?' });
    expect(parseCommandLine('/quit', commands)).toEqual({ kind: 'error', error: '`/quit` is not available in the web UI' });
    expect(parseCommandLine('/quit', commands, 'tui').kind).toBe('command');
    expect(parseCommandLine('/fork now', commands)).toEqual({ kind: 'error', error: '`/fork` takes at most 0 argument(s); usage: /fork' });
    expect(parseCommandLine('/diff', commands)).toEqual({ kind: 'error', error: '`/diff` needs <path>; usage: /diff <path>' });
    expect(parseCommandLine('/help "new', commands)).toEqual({ kind: 'error', error: '`/help`: a quote is not closed' });
    expect(parseCommandLine('/', commands).kind).toBe('error');
  });
});

describe('suggestions and tokens', () => {
  it('measures transpositions as one edit', () => {
    expect(editDistance('hepl', 'help')).toBe(1);
    expect(editDistance('', 'abc')).toBe(3);
  });

  it('suggests a unique prefix or the closest name', () => {
    expect(suggestCommand(commands, 'thr')).toBe('threads');
    expect(suggestCommand(commands, 'frok')).toBe('fork');
    expect(suggestCommand(commands, 'zzzzzz')).toBeUndefined();
    // `/exit` is TUI-only, so the web does not suggest it.
    expect(suggestCommand(commands, 'exot')).toBeUndefined();
    expect(suggestCommand(commands, 'exot', 'tui')).toBe('quit');
  });

  it('splits quoted tokens', () => {
    expect(nextToken('"a b"c d')).toEqual(['a bc', ' d']);
    expect(nextToken("'open")).toBeNull();
  });
});

describe('popup and palette', () => {
  it('opens the popup only for a bare /name', () => {
    expect(popupQuery('/')).toBe('');
    expect(popupQuery('/Fo')).toBe('fo');
    expect(popupQuery('/new goal')).toBeNull();
    expect(popupQuery('//x')).toBeNull();
    expect(popupQuery('hi')).toBeNull();
  });

  it('ranks name prefix, then alias prefix, then substring; web hides TUI-only', () => {
    expect(names(completeCommands(commands, ''))).toEqual(['help', 'new', 'fork', 'clear', 'threads', 'diff']);
    expect(names(completeCommands(commands, 're'))).toEqual(['threads']);
    expect(names(completeCommands(commands, 'ex', 'tui'))).toEqual(['quit']);
    expect(names(completeCommands(commands, 'ead'))).toEqual(['threads']);
    expect(names(completeCommands(commands, 'thread'))).toEqual(['threads']);
  });

  it('palette also matches words in the summary', () => {
    expect(names(paletteMatches(commands, 'history'))).toEqual(['clear']);
    expect(names(paletteMatches(commands, 'f'))[0]).toBe('fork');
  });

  it('wraps the selection and completes with a space when there are arguments', () => {
    expect(moveSelection(0, -1, 3)).toBe(2);
    expect(moveSelection(2, 1, 3)).toBe(0);
    expect(moveSelection(9, 1, 3)).toBe(0);
    expect(moveSelection(0, 1, 0)).toBe(0);
    expect(completion(commands[1]!)).toBe('/new ');
    expect(completion(commands[2]!)).toBe('/fork');
    expect(needsArgs(commands[1]!)).toBe(false);
    expect(needsArgs(commands[6]!)).toBe(true);
    expect(commandUsage(commands[0]!)).toBe('/help [command]');
  });
});

describe('help and run rules', () => {
  it('groups web commands and drops empty groups', () => {
    const groups = groupCommands(catalog);
    expect(groups.map((g) => g.label)).toEqual(['Thread', 'Worktree']);
    expect(names(groups[0]!.commands)).not.toContain('quit');
  });

  it('blocks mutating commands during a run and thread commands without a thread', () => {
    const fork = commands[2]!;
    expect(commandBlocked(fork, { busy: true, hasThread: true })).toMatch(/waits/);
    expect(commandBlocked(fork, { busy: false, hasThread: false })).toMatch(/needs an open thread/);
    expect(commandBlocked(commands[0]!, { busy: true, hasThread: false })).toBeNull();
  });
});
