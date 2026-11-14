import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { agoText, catalogRows, contextText } from '../api/agentModels.js';
import type { ModelCatalogReply } from '../api/generated.js';
import { cliDefaultPick, ModelPicker, noKeyHelp, pickerProviders } from './ModelPicker.js';

const catalog: ModelCatalogReply = {
  providers: [
    { provider: 'openrouter', fetchedMs: 0, models: [{ id: 'a/alpha', name: 'Alpha', context: 128000 }, { id: 'b/beta' }] },
    { provider: 'anthropic', fetchedMs: 0, models: [{ id: 'claude-x', name: 'Claude X' }] },
  ],
};

describe('model picker', () => {
  it('lists every provider model, the current one first, and filters by words and provider', () => {
    const current = { provider: 'openrouter', model: 'b/beta' };
    expect(catalogRows(catalog, current, '', null).map((r) => r.model)).toEqual(['b/beta', 'a/alpha', 'claude-x']);
    expect(catalogRows(catalog, current, 'claude', null).map((r) => r.model)).toEqual(['claude-x']);
    expect(catalogRows(catalog, current, 'alpha openrouter', null).map((r) => r.model)).toEqual(['a/alpha']);
    expect(catalogRows(catalog, current, '', 'anthropic').map((r) => r.model)).toEqual(['claude-x']);
    expect(catalogRows(catalog, { provider: 'openrouter', model: 'z/custom' }, '', null)[0]!.model).toBe('z/custom');
  });

  it("in a dialog, choosing a CLI provider picks its CLI default, so Start uses it", () => {
    const models = { instances: [{ id: 'codex', driver: 'codex-cli', displayName: 'Codex', available: true, configDir: '' }] } as never;
    const codex = { id: 'cli:codex', cli: true, off: null };
    const claude = { provider: 'cli:claude', model: 'claude-cli' };
    expect(cliDefaultPick(codex, models, claude)).toEqual({ provider: 'cli:codex', model: 'codex-cli' });
    expect(cliDefaultPick(codex, models, { provider: 'cli:codex', model: 'gpt-5' })).toBeNull();
    expect(cliDefaultPick({ ...codex, off: 'not signed in' }, models, claude)).toBeNull();
    expect(cliDefaultPick({ id: 'openrouter', cli: false, off: null }, models, claude)).toBeNull();
  });

  it('formats context sizes and ages', () => {
    expect(contextText(128000)).toBe('128k');
    expect(contextText(1_048_576)).toBe('1M');
    expect(agoText(0, 3 * 3_600_000)).toBe('3 h ago');
    expect(agoText(0, 10_000)).toBe('just now');
  });

  it('asks for the provider first, naming how each one bills, then lists only its models', () => {
    const models = { instances: [{ id: 'claude-max', driver: 'claude', displayName: 'Claude Code', available: true, reason: null, adapter: null, configDir: '' }] } as never;
    const html = renderToStaticMarkup(
      <ModelPicker current={{ provider: 'openrouter', model: 'a/alpha' }} models={models} locked={false} onPick={() => undefined} initial={catalog} nowMs={0} />,
    );
    const providers = [...html.matchAll(/class="model-provider-name">([^<]+)<\/span><span class="model-provider-billing">([^<]+)</g)].map((m) => `${m[1]}: ${m[2]}`);
    expect(providers).toEqual([
      'openrouter: OpenRouter API key, billed per token by OpenRouter',
      'anthropic: anthropic API key, billed per token',
      'Claude Code: Your Claude Code CLI login (its plan or subscription)',
    ]);
    expect(html).toMatch(/role="radio" aria-checked="true" class="model-provider on"[^>]*><span class="model-provider-name">openrouter</);
    expect(html).toContain('2 · Model on openrouter');
    expect(html).toMatch(/aria-selected="true"[^>]*><span class="model-row-id">a\/alpha</);
    expect(html).toContain('128k');
    // Only the chosen provider's models: anthropic's are not listed.
    expect(html).not.toContain('claude-x');
  });

  it('shows an API provider without a key, off, and says how to add the key', () => {
    const accounts = [
      { provider: 'openrouter', keyVar: 'OPENROUTER_API_KEY', available: true },
      { provider: 'openai', keyVar: 'OPENAI_API_KEY', available: false },
    ];
    expect(pickerProviders(catalog, null, accounts).map((p) => `${p.id}:${p.off ? 'off' : 'on'}`)).toEqual(['openrouter:on', 'anthropic:on', 'openai:off']);
    expect(noKeyHelp(accounts[1]!)).toBe('No key. To use openai: set OPENAI_API_KEY in the environment and start Connor again, or enter a key under Providers on the Providers page (or `/login openai`).');
    const html = renderToStaticMarkup(
      <ModelPicker current={{ provider: 'openai', model: 'gpt-x' }} models={null} locked={false} onPick={() => undefined} initial={catalog} accounts={accounts} nowMs={0} />,
    );
    expect(html).toContain('No key: select to see how to add one');
    expect(html).toContain('2 · Add a key for openai');
    expect(html).toContain('set OPENAI_API_KEY in the environment');
    expect(html).not.toContain('Search');
  });

  it('a CLI instance offers Load models, then lists what its session offers beside the CLI default', () => {
    const models = { instances: [{ id: 'claude-max', driver: 'claude-cli', displayName: 'Claude Code', available: true, reason: null, adapter: null, configDir: '' }] } as never;
    const before = renderToStaticMarkup(<ModelPicker current={{ provider: 'cli:claude-max', model: 'claude-cli' }} models={models} locked={false} onPick={() => undefined} initial={catalog} nowMs={0} />);
    expect(before).toContain('2 · Model on Claude Code');
    expect(before).toContain('>Load models<');
    expect(before).toMatch(/aria-selected="true"[^>]*><span class="model-row-id">CLI default</);
    const loaded = { providers: [...catalog.providers, { provider: 'cli:claude-max', fetchedMs: 0, models: [{ id: 'sonnet' }, { id: 'opus', name: 'Opus' }] }] };
    const after = renderToStaticMarkup(<ModelPicker current={{ provider: 'cli:claude-max', model: 'opus' }} models={models} locked={false} onPick={() => undefined} initial={loaded} nowMs={0} />);
    expect(after).toContain('↻ Refresh models');
    expect(after).toMatch(/aria-selected="true"[^>]*><span class="model-row-id">opus</);
    expect(after).toContain('>sonnet<');
    // A saved CLI list is not an API provider card.
    expect(after.match(/class="model-provider-name">cli:/g)).toBeNull();
  });

  it('browses without picking on the Providers page, marking the default', () => {
    const html = renderToStaticMarkup(<ModelPicker current={{ provider: 'openrouter', model: 'b/beta' }} models={null} locked initial={catalog} nowMs={0} />);
    expect(html).not.toContain('<button role="option"');
    expect(html).toMatch(/class="model-row browse on"><span class="model-row-id">b\/beta<\/span><span class="model-row-meta">default<\/span>/);
    expect(html).toContain('placeholder="Search 2 openrouter models"');
  });
});
