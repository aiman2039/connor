import { describe, expect, it } from 'vitest';

import { deleteConfirmText, keySource, logoutNote, parseArchiveArg, parseDeleteArg, parseProviderArg, visibleThreads, type ProviderView, type ProvidersView } from './accountCommands.js';
import type { AgentThreadHeader } from '../api/types.js';

const provider = (over: Partial<ProviderView>): ProviderView => ({
  provider: 'openai',
  keyVar: 'OPENAI_API_KEY',
  envKey: false,
  sessionKey: false,
  available: false,
  models: ['gpt-5'],
  isDefault: false,
  ...over,
});

const view = (p: ProviderView): ProvidersView => ({ providers: [p], default: null, note: 'memory only' });

const header = (id: string, archived = false): AgentThreadHeader => ({ id, goal: id, provider: 'anthropic', model: 'm', created_ms: 1, ...(archived ? { archived } : {}) });

describe('account commands', () => {
  it('reads provider arguments and refuses device sign-in', () => {
    expect(parseProviderArg(' OpenAI ')).toEqual({ provider: 'openai' });
    expect(parseProviderArg('openrouter')).toEqual({ provider: 'openrouter' });
    expect(parseProviderArg('gemini')).toHaveProperty('error');
    expect(parseProviderArg('openrouter:work')).toEqual({ provider: 'openrouter:work' });
    expect(parseProviderArg('openrouter:')).toHaveProperty('error');
    expect(parseProviderArg('cli:claude')).toHaveProperty('error');
    expect(parseProviderArg(undefined)).toHaveProperty('error');
    const device = parseProviderArg('openai --device');
    expect('error' in device && device.error).toContain('not an API key');
  });

  it('reads /archive and /delete arguments', () => {
    expect(parseArchiveArg(undefined)).toEqual({ action: 'on' });
    expect(parseArchiveArg('off')).toEqual({ action: 'off' });
    expect(parseArchiveArg('show')).toEqual({ action: 'show' });
    expect(parseArchiveArg('sideways')).toHaveProperty('error');
    expect(parseDeleteArg('')).toEqual({ force: false });
    expect(parseDeleteArg('--force')).toEqual({ force: true });
    expect(parseDeleteArg('now')).toHaveProperty('error');
  });

  it('says where a key comes from without the key', () => {
    expect(keySource(provider({}))).toBe('no key');
    expect(keySource(provider({ envKey: true, available: true }))).toBe('OPENAI_API_KEY (environment)');
    expect(keySource(provider({ sessionKey: true, available: true }))).toBe('/login key');
    expect(keySource(provider({ sessionKey: true, envKey: true, available: true }))).toBe('/login key (replaces OPENAI_API_KEY)');
  });

  it('says what /logout left', () => {
    expect(logoutNote('openai', true, view(provider({})))).toBe('openai: /login key forgotten. openai has no key now.');
    expect(logoutNote('openai', true, view(provider({ envKey: true })))).toContain('cannot be cleared here');
    expect(logoutNote('openai', false, view(provider({ envKey: true })))).toContain('has no /login key');
    expect(logoutNote('openai', false, view(provider({})))).toBe('openai has no key to forget.');
  });

  it('hides archived threads unless shown, but keeps the open one', () => {
    const threads = [header('a'), header('b', true), header('c', true)];
    expect(visibleThreads(threads, false, null).map((t) => t.id)).toEqual(['a']);
    expect(visibleThreads(threads, false, 'c').map((t) => t.id)).toEqual(['a', 'c']);
    expect(visibleThreads(threads, true, null).map((t) => t.id)).toEqual(['a', 'b', 'c']);
  });

  it('names the main thread in the delete confirm', () => {
    const worktree = { path: '/r/.connor-state/worktrees/x', branch: 'connor/x' };
    const main = deleteConfirmText({ title: 'Main', isMain: true, worktree, force: false });
    expect(main).toContain('This is your main thread');
    expect(main).toContain('branch connor/x is kept');
    const other = deleteConfirmText({ title: 'Fix', isMain: false, worktree: null, force: true });
    expect(other).toBe('Delete thread “Fix”? The thread log is deleted; this cannot be undone.');
    expect(deleteConfirmText({ title: 'Fix', isMain: false, worktree, force: true })).toContain('with any uncommitted changes');
  });
});
