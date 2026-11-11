import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { AgentSettingsReply } from '../api/generated.js';
import { draftOf, formatArgv, parseArgv, settingsOf, summary } from './agentSettings.js';
import { AgentSettingsEditor } from './AgentSettingsEditor.js';

describe('agent settings', () => {
  it('splits and joins command lines with quotes', () => {
    expect(parseArgv(`sh -c "echo hi" 'a b'`)).toEqual(['sh', '-c', 'echo hi', 'a b']);
    expect(parseArgv('  cargo   test  ')).toEqual(['cargo', 'test']);
    expect(parseArgv('x ""')).toEqual(['x', '']);
    const argv = ['sh', '-c', 'echo "hi"', 'plain'];
    expect(parseArgv(formatArgv(argv))).toEqual(argv);
  });

  it('round-trips settings and drops blank rules and empty prompt fields', () => {
    const draft = draftOf({ rules: ['a'], prompt: { systemPrefix: 'p' }, mcp: { docs: { command: ['npx', 'docs'] } } });
    draft.rules.push('  ');
    draft.prompt.userSuffix = '   ';
    expect(settingsOf(draft)).toEqual({ rules: ['a'], prompt: { systemPrefix: 'p' }, hooks: [], checks: [], mcp: { docs: { command: ['npx', 'docs'] } } });
  });

  it('sums up a folder in one line', () => {
    expect(summary({ rules: ['a', 'b'], hooks: [{ event: 'turn_end', command: ['x'] }] })).toBe('2 rules · 1 hook');
    expect(summary({})).toBe('nothing');
  });

  it('shows the inherited folders and the own sections of a component', () => {
    const reply: AgentSettingsReply = {
      folder: 'apps/a',
      component: true,
      settings: { rules: ['Keep it pure.'], hooks: [{ event: 'pre_tool', command: ['scripts/guard.sh'], tools: ['write_file'] }] },
      inherited: [{ folder: '.', settings: { rules: ['Root rule.'] } }],
    };
    const html = renderToStaticMarkup(<AgentSettingsEditor folder="apps/a" initial={reply} />);
    expect(html).toContain('1 rule');
    for (const title of ['Rules', 'Prompt', 'Hooks', 'Checks', 'MCP servers']) expect(html).toContain(`<h4>${title}</h4>`);
    expect(html).toContain('value="Keep it pure."');
    expect(html).toContain('value="scripts/guard.sh"');
    expect(html).toContain('value="write_file"');
  });

  it('says a plain folder has no settings of its own', () => {
    const html = renderToStaticMarkup(<AgentSettingsEditor folder="docs" initial={{ folder: 'docs', component: false, settings: {}, inherited: [] }} />);
    expect(html).toContain('has no .connor.jsonc');
    expect(html).not.toContain('<h4>Rules</h4>');
  });
});
