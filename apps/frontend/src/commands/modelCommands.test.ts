import { describe, expect, it } from 'vitest';

import { effortLine, formatTokens, gateOffHelp, parseModelArg, statusRows } from './modelCommands.js';
import type { ThreadStatus } from '../api/types.js';

describe('parseModelArg', () => {
  it('reads provider/model and bare model ids', () => {
    expect(parseModelArg('openai/gpt-5', 'anthropic')).toEqual({ provider: 'openai', model: 'gpt-5' });
    expect(parseModelArg('openrouter/anthropic/claude-sonnet-5-5', 'openai')).toEqual({ provider: 'openrouter', model: 'anthropic/claude-sonnet-5-5' });
    expect(parseModelArg('claude-haiku-5-5', 'anthropic')).toEqual({ provider: 'anthropic', model: 'claude-haiku-5-5' });
    expect(parseModelArg('meta-llama/llama-4', 'openrouter')).toEqual({ provider: 'openrouter', model: 'meta-llama/llama-4' });
    expect(parseModelArg('openai/', 'anthropic')).toEqual({ provider: 'anthropic', model: 'openai/' });
  });

  it('reads a named API instance and keeps a bare model id on it', () => {
    expect(parseModelArg('openrouter:work/openai/gpt-5', 'anthropic')).toEqual({ provider: 'openrouter:work', model: 'openai/gpt-5' });
    expect(parseModelArg('gpt-5-nano', 'openai:home')).toEqual({ provider: 'openai:home', model: 'gpt-5-nano' });
    expect(parseModelArg('gemini:x/y', 'anthropic')).toEqual({ provider: 'anthropic', model: 'gemini:x/y' });
  });

  it('refuses empty text and spaces', () => {
    expect(parseModelArg('  ', 'anthropic')).toHaveProperty('error');
    expect(parseModelArg('gpt 5', 'anthropic')).toHaveProperty('error');
  });
});

const status: ThreadStatus = {
  threadId: 't1',
  goal: '',
  scope: '.',
  provider: 'anthropic',
  model: 'claude-opus-5-5',
  effort: 'high',
  effortSet: false,
  missingKey: 'ANTHROPIC_API_KEY',
  worktree: { path: '.connor-state/worktrees/t1', branch: 'connor/t1' },
  contextTokens: 12345,
  usage: { input_tokens: 2000, output_tokens: 40, cache_read_tokens: 10, cache_write_tokens: 0 },
  cost: { tokensReported: true, microUsd: 8_802, priceSource: 'built-in 2026-11-10' },
  compactAtTokens: 150000,
  sandbox: 'seatbelt',
  mcp: [{ name: 'docs', state: 'running' }],
  turnGate: { on: false, reason: 'repo not trusted' },
  notes: [],
  run: { machine: 'apps/backend/src/agent.RunPhase', phase: 'idle', last: null },
};

describe('status', () => {
  it('formats tokens with separators', () => {
    expect(formatTokens(1234567)).toBe('1,234,567');
    expect(formatTokens(0)).toBe('0');
  });

  it('lists every row and the estimated cost with its price date', () => {
    const rows = Object.fromEntries(statusRows(status));
    expect(rows.Goal).toBe('(none)');
    expect(rows.Scope).toBe('repo root');
    expect(rows.Worktree).toBe('.connor-state/worktrees/t1 (branch connor/t1)');
    expect(rows.Key).toBe('missing; set ANTHROPIC_API_KEY');
    expect(rows.Effort).toBe('high (default)');
    expect(rows.Context).toBe('12,345 on the last call; compacts above 150,000');
    expect(rows.Tokens).toBe('in 2,000 (cache read 10, cache write 0) · out 40');
    expect(rows.Cost).toBe('<$0.01 est. (price: built-in 2026-11-10; an estimate, not a bill)');
    expect(rows.MCP).toBe('docs: running');
    expect(rows['Turn gate']).toBe('off: repo not trusted');
    expect(rows['Gate help']).toBe(gateOffHelp('repo not trusted'));
    expect(gateOffHelp('repo not trusted')).toContain('trust prompt');
    const plain = Object.fromEntries(statusRows({ ...status, missingKey: null, effort: null, provider: 'openai', mcp: [], worktree: null, turnGate: { on: true, reason: null } }));
    expect(plain['Turn gate']).toBe('on');
    expect(plain['Gate help']).toBeUndefined();
    expect(plain.Key).toBeUndefined();
    expect(plain.Effort).toBe('not used by openai');
    expect(plain.MCP).toBe('none configured');
    expect(plain.Worktree).toBe('none (main tree)');
    const cli = Object.fromEntries(statusRows({ ...status, provider: 'cli:claude', cost: { tokensReported: false, microUsd: null, priceSource: null } }));
    expect(cli.Tokens).toBe('n/a (the CLI instance reports none)');
    expect(cli.Cost).toBe('n/a: this CLI instance reports no tokens');
  });

  it('says where the effort comes from', () => {
    expect(effortLine({ provider: 'anthropic', effort: 'low', effortSet: true })).toContain('Effort: low (this thread)');
    expect(effortLine({ provider: 'anthropic', effort: 'high', effortSet: false })).toContain('(default)');
    expect(effortLine({ provider: 'openai', effort: null, effortSet: false })).toBe('The openai provider has no reasoning effort setting.');
  });
});
