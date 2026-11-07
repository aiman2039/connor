import { describe, expect, it } from 'vitest';

import { alwaysLabel, clip, describeApproval, describeToolCall, runNotes, scopeForNode } from './agentView.js';

describe('agent view helpers', () => {
  it('scopes folders to themselves and files to their folder', () => {
    expect(scopeForNode({ kind: 'folder', folder: 'apps/cli' })).toBe('apps/cli');
    expect(scopeForNode({ kind: 'file', folder: 'apps/cli/src/main.rs' })).toBe('apps/cli/src');
    expect(scopeForNode({ kind: 'file', folder: 'Cargo.toml' })).toBe('.');
    expect(scopeForNode({ kind: 'folder', folder: '' })).toBe('.');
  });

  it('describes approvals', () => {
    const write = { kind: 'write' as const, path: 'b/x.rs', reason: 'outside scope `a`' };
    const command = { kind: 'command' as const, argv: ['cargo', 'fmt'] };
    expect(describeApproval(write)).toBe('Write b/x.rs: outside scope `a`');
    expect(describeApproval(command)).toBe('Run `cargo fmt` (not on the verify allowlist)');
    expect(alwaysLabel(write)).toBe('Widen scope');
    expect(alwaysLabel(command)).toBe('Always allow this command');
  });

  it('clips tool calls', () => {
    const entry = { kind: 'tool_call' as const, id: 'c1', name: 'read_file', input: { path: 'a.rs' } };
    expect(describeToolCall(entry)).toBe('read_file {"path":"a.rs"}');
    expect(clip('abcdef', 3)).toBe('abc…');
  });

  it('collects run notes', () => {
    const notes = runNotes({
      end: 'step_limit',
      events: [
        { type: 'context', items: [{ source: 'AGENTS.md', tokens: 120, rule: true }, { source: 'goal', tokens: 5, rule: false }], total_tokens: 125 },
        { type: 'notice', text: 'turn served by fallback model `x`' },
        { type: 'scope_changed', scope: '.' },
        { type: 'usage', usage: {} },
        { type: 'compacted', summary: 's', removed_messages: 4 },
        { type: 'hook', event: 'pre_tool', command: 'guard.sh', outcome: 'block', text: 'no writes' },
        { type: 'check', run: { component: 'a', command: 'cargo test', ok: true, output: '' } },
        { type: 'check', run: { component: 'a', command: 'npm test', ok: false, output: '1 failed' } },
      ],
    });
    expect(notes).toEqual([
      'Context ~125 tokens: AGENTS.md 120, goal 5',
      'turn served by fallback model `x`',
      'Scope widened to .',
      'Compacted 4 older message(s) into the summary',
      'Hook pre_tool (guard.sh) block: no writes',
      'Check passed: cargo test (a)',
      'Check failed: npm test (a); the model sees it next turn: 1 failed',
      'Stopped at the step limit. Send a message to continue.',
    ]);
  });
});
