import { describe, expect, it } from 'vitest';

import { contextChip, customModel, groupModels, initialModel, keyedProviders, lockReason, mainThreadStart, modelKey, modelLabel, modelOptions, parseModelKey, quotaText, sameModel, serverModelLabel } from './agentModels.js';
import type { AgentModels } from './types.js';

const models: AgentModels = {
  default: { provider: 'anthropic', model: 'claude-opus-5-5' },
  available: [
    { provider: 'anthropic', model: 'claude-opus-5-5', label: 'claude-opus-5-5 (default)' },
    { provider: 'anthropic', model: 'claude-haiku-5-5', label: 'claude-haiku-5-5' },
    { provider: 'openrouter', model: 'openai/gpt-5-nano', label: 'openai/gpt-5-nano' },
  ],
  providers: ['anthropic', 'openrouter'],
};

describe('model keys and labels', () => {
  it('round-trips provider and model ids with slashes', () => {
    const choice = { provider: 'openrouter', model: 'anthropic/claude-sonnet-5-5' };
    expect(modelKey(choice)).toBe('openrouter|anthropic/claude-sonnet-5-5');
    expect(parseModelKey(modelKey(choice))).toEqual(choice);
    expect(parseModelKey('openrouter|')).toBeNull();
    expect(parseModelKey('|x')).toBeNull();
    expect(modelLabel(choice)).toBe('openrouter · anthropic/claude-sonnet-5-5');
    expect(sameModel(choice, { ...choice })).toBe(true);
    expect(sameModel(choice, null)).toBe(false);
  });
});

describe('groupModels', () => {
  it('groups by provider in server order', () => {
    expect(groupModels(models).map((g) => [g.provider, g.models.map((m) => m.model)])).toEqual([
      ['anthropic', ['claude-opus-5-5', 'claude-haiku-5-5']],
      ['openrouter', ['openai/gpt-5-nano']],
    ]);
  });

  it('puts a current model that is not listed first in its group', () => {
    const groups = groupModels(models, { provider: 'openrouter', model: 'x/custom' });
    expect(groups[1]!.models[0]).toEqual({ model: 'x/custom', label: 'x/custom (current)' });
    expect(groupModels(models, { provider: 'anthropic', model: 'claude-haiku-5-5' })[0]!.models).toHaveLength(2);
    expect(groupModels(null, { provider: 'openai', model: 'gpt-5' })).toEqual([
      { provider: 'openai', models: [{ model: 'gpt-5', label: 'gpt-5 (current)' }] },
    ]);
  });

  it('gives a named API instance its own group, keyed like a provider', () => {
    const withWork: AgentModels = {
      ...models,
      available: [...models.available, { provider: 'openrouter:work', model: 'openai/gpt-5-nano', label: 'openai/gpt-5-nano' }],
    };
    expect(groupModels(withWork).map((g) => g.provider)).toEqual(['anthropic', 'openrouter', 'openrouter:work']);
    expect(keyedProviders(withWork)).toEqual(['anthropic', 'openrouter', 'openrouter:work']);
    expect(keyedProviders(null)).toEqual([]);
  });
});

describe('modelOptions and initialModel', () => {
  it('labels options with the provider', () => {
    const options = modelOptions(models);
    expect(options[0]).toEqual({
      value: 'anthropic|claude-opus-5-5',
      label: 'anthropic · claude-opus-5-5 (default)',
      hint: 'anthropic model claude-opus-5-5',
    });
    expect(options).toHaveLength(3);
  });

  it('starts from the current thread, else the default', () => {
    expect(initialModel(models, { provider: 'openrouter', model: 'm' })).toEqual({ provider: 'openrouter', model: 'm' });
    expect(initialModel(models, null)).toEqual(models.default);
    expect(initialModel(null)).toBeNull();
  });

  it('starts on the instance model.provider names', () => {
    const instance = { id: 'claude-work', driver: 'claude-cli', displayName: 'Work', available: true, configDir: '~/.claude-work' };
    const cli = { ...models, default: null, defaultProvider: 'cli:claude-work', instances: [instance] };
    expect(initialModel(cli, null)).toEqual({ provider: 'cli:claude-work', model: 'claude-cli' });
    const api = { ...models, default: { provider: 'openrouter', model: 'm', instance: 'work' }, defaultProvider: 'openrouter:work' };
    expect(initialModel(api, null)).toEqual({ provider: 'openrouter:work', model: 'm' });
  });

  it('with no API key, starts on a signed-in CLI, not the keyless default provider', () => {
    const codex = { id: 'codex', driver: 'codex-cli', displayName: 'Codex', available: true, configDir: '~/.codex' };
    const keyless = { default: null, defaultProvider: 'anthropic', available: [], providers: [], instances: [codex] };
    expect(initialModel(keyless, null)).toEqual({ provider: 'cli:codex', model: 'codex-cli' });
    expect(initialModel({ ...keyless, instances: [{ ...codex, available: false }] }, null)).toBeNull();
  });
});

describe('quotaText', () => {
  it('shows reported windows as reported and the rest as n/a', () => {
    expect(quotaText(undefined)).toBe('5-hour: n/a · weekly: n/a');
    const fiveHour = { kind: 'five_hour', utilization: 0.82, status: 'allowed_warning', resetsAtMs: Date.UTC(2026, 10, 10, 19), seenMs: 1 };
    expect(quotaText({ fiveHour, weekly: null, windows: {} })).toBe(
      '5-hour: 0.82 used (allowed_warning), resets 2026-11-10 19:00 UTC · weekly: n/a',
    );
  });
});

describe('customModel', () => {
  it('accepts a trimmed id without spaces', () => {
    expect(customModel('openrouter', '  meta/llama-5 ')).toEqual({ provider: 'openrouter', model: 'meta/llama-5' });
    expect(customModel('openrouter', 'two words')).toBeNull();
    expect(customModel('', 'x')).toBeNull();
    expect(customModel('openai', ' ')).toBeNull();
  });
});

describe('contextChip', () => {
  it('counts non-empty lines', () => {
    expect(contextChip(null)).toBeNull();
    expect(contextChip('  ')).toBeNull();
    expect(contextChip('node a')).toBe('Context attached · 1 line');
    expect(contextChip('a\n\nb\n')).toBe('Context attached · 2 lines');
  });
});

describe('serverModelLabel', () => {
  it('drops a repeated provider only', () => {
    expect(serverModelLabel('openai openai/gpt-5-nano')).toBe('openai/gpt-5-nano');
    expect(serverModelLabel('openai gpt-5')).toBe('openai gpt-5');
    expect(serverModelLabel('')).toBe('');
  });
});

describe('lockReason', () => {
  it('refuses another provider or model id of a locked key only', () => {
    const locked = { locks: [{ key: 'model.provider', value: 'anthropic', reason: 'locked by managed settings (/h/m.jsonc)' }] };
    expect(lockReason(locked, { provider: 'anthropic', model: 'claude-haiku-5-5' })).toBeNull();
    expect(lockReason(locked, { provider: 'cli:work', model: 'claude-cli' })).toBe(
      'model.provider is anthropic: locked by managed settings (/h/m.jsonc)',
    );
    expect(lockReason({ locks: [{ key: 'model.effort', value: 'low', reason: 'r' }] }, { provider: 'openai', model: 'x' })).toBeNull();
    expect(lockReason(models, { provider: 'openai', model: 'x' })).toBeNull();
  });
});

describe('main thread start', () => {
  const cli = (id: string, driver: 'claude-cli' | 'codex-cli' | 'opencode-cli', available: boolean) => ({ id, driver, displayName: id, available, reason: available ? null : 'not signed in', adapter: null, configDir: '' });
  const keyless = { default: null, available: [], defaultProvider: 'openrouter' };
  it('uses the server default or a keyed model when there is one', () => {
    expect(mainThreadStart(null)).toEqual({ kind: 'default' });
    expect(mainThreadStart({ ...keyless, default: { provider: 'anthropic', model: 'm' }, instances: [] }).kind).toBe('default');
    expect(mainThreadStart({ ...keyless, available: [{ provider: 'openai', model: 'gpt' } as never], instances: [] })).toEqual({ kind: 'pick', choice: { provider: 'openai', model: 'gpt' } });
  });

  it('starts on a signed-in CLI when no model has a key, never on an unavailable one', () => {
    expect(mainThreadStart({ ...keyless, instances: [cli('oc', 'opencode-cli', true), cli('cx', 'codex-cli', true), cli('cl', 'claude-cli', false)] })).toEqual({
      kind: 'cli',
      choice: { provider: 'cli:cx', model: 'codex-cli' },
      name: 'cx',
    });
    expect(mainThreadStart({ ...keyless, defaultProvider: 'cli:oc', instances: [cli('oc', 'opencode-cli', true), cli('cl', 'claude-cli', true)] }).kind === 'cli' && mainThreadStart({ ...keyless, defaultProvider: 'cli:oc', instances: [cli('oc', 'opencode-cli', true), cli('cl', 'claude-cli', true)] })).toMatchObject({ choice: { provider: 'cli:oc' } });
    expect(mainThreadStart({ ...keyless, instances: [cli('cl', 'claude-cli', false)] })).toEqual({ kind: 'none' });
  });
});
