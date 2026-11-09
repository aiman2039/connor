import { describe, expect, it } from 'vitest';

import { completeCommands, groupCommands, parseCommandLine } from './commands.js';
import { CUSTOM_GROUP, customRunPlan, customSpec, initNote, parseInitArg, withCustom } from './setupCommands.js';
import type { CommandCatalog, CommandSpec, CustomCommand } from '../api/types.js';

const builtin = (name: string, aliases: string[] = []): CommandSpec => ({
  name,
  aliases,
  args: [],
  summary: `${name} summary`,
  details: '',
  group: 'thread',
  surfaces: { tui: true, web: true },
  needsThread: false,
  readOnly: false,
});

const custom = (name: string, extra: Partial<CustomCommand> = {}): CustomCommand => ({
  name,
  description: '',
  argumentHint: null,
  model: null,
  scope: null,
  template: 'Do $ARGUMENTS',
  source: `.connor/commands/${name}.md`,
  ...extra,
});

const catalog = (customs: CustomCommand[]): CommandCatalog => ({
  groups: [{ id: 'thread', label: 'Thread' }],
  commands: [builtin('help'), builtin('quit', ['exit'])],
  custom: { commands: customs, warnings: [] },
});

describe('withCustom', () => {
  it('adds custom commands after the built-ins under their own group', () => {
    const merged = withCustom(catalog([custom('review', { description: 'Review a file', argumentHint: '<file>' })]));
    expect(merged.groups.map((g) => g.id)).toEqual(['thread', CUSTOM_GROUP.id]);
    expect(merged.commands.map((c) => c.name)).toEqual(['help', 'quit', 'review']);
    const review = merged.commands[2]!;
    expect(review.summary).toBe('Review a file');
    expect(review.args).toEqual([{ name: 'file', kind: 'text', required: false }]);
    expect(review.custom?.source).toBe('.connor/commands/review.md');
    expect(groupCommands(merged).map((g) => g.label)).toEqual(['Thread', CUSTOM_GROUP.label]);
  });

  it('keeps the catalog as it is without custom commands, and built-ins win', () => {
    const plain = catalog([]);
    expect(withCustom(plain)).toBe(plain);
    expect(withCustom(catalog([custom('exit')])).commands.map((c) => c.name)).toEqual(['help', 'quit']);
  });

  it('is found by the popup and parsed with the rest of the line as its argument', () => {
    const merged = withCustom(catalog([custom('review')]));
    expect(completeCommands(merged.commands, 'rev').map((c) => c.name)).toEqual(['review']);
    const line = parseCommandLine('/review src/a.rs "two words"', merged.commands);
    expect(line.kind).toBe('command');
    if (line.kind === 'command') {
      expect(line.command.spec.custom?.name).toBe('review');
      expect(line.command.args).toEqual(['src/a.rs "two words"']);
    }
  });
});

describe('customSpec', () => {
  it('describes the file, model and scope', () => {
    const spec = customSpec(custom('ship', { model: 'openai/gpt-5', scope: 'apps/cli', argumentHint: '<version> [notes]' }));
    expect(spec.summary).toBe('Custom command from .connor/commands/ship.md');
    expect(spec.args[0]!.name).toBe('<version> [notes]');
    expect(spec.details).toContain('Switches the thread to openai/gpt-5 first.');
    expect(spec.details).toContain('Runs in a thread scoped to apps/cli');
    expect(spec.needsThread).toBe(true);
  });
});

describe('customRunPlan', () => {
  const expanded = { name: 'fix', prompt: 'Fix it', model: null, scope: null, source: '.connor/commands/fix.md' };
  it('runs in place without scope or model', () => {
    expect(customRunPlan(expanded, 'a')).toEqual({ newScope: null, model: null, notes: [] });
  });
  it('starts a new thread only when the scope differs, and says so', () => {
    expect(customRunPlan({ ...expanded, scope: 'a' }, 'a').newScope).toBeNull();
    const plan = customRunPlan({ ...expanded, scope: 'b', model: 'anthropic/x' }, 'a');
    expect(plan.newScope).toBe('b');
    expect(plan.model).toBe('anthropic/x');
    expect(plan.notes[0]).toContain('new thread scoped to b');
    expect(plan.notes[1]).toContain('switches this thread to anthropic/x');
    expect(customRunPlan({ ...expanded, scope: '.' }, null).newScope).toBeNull();
  });
});

describe('parseInitArg and initNote', () => {
  it('takes one component folder or none', () => {
    expect(parseInitArg(undefined)).toEqual({ component: undefined });
    expect(parseInitArg(' apps/cli ')).toEqual({ component: 'apps/cli' });
    expect(parseInitArg('a b')).toHaveProperty('error');
  });
  it('says what happened when there is nothing to confirm', () => {
    expect(initNote({ kind: 'created', component: 'b', file: 'b/.connor.md', content: '' })).toContain('/init wrote b/.connor.md');
    const proposal = { kind: 'proposal' as const, component: 'a', file: 'a/.connor.md', base: 'x', content: 'x', diff: '', addedUses: [] };
    expect(initNote(proposal)).toContain('no change');
    expect(initNote({ ...proposal, diff: '@@' })).toBeNull();
  });
});
