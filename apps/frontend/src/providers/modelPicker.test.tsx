import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import { agoText, catalogRows, contextText } from '../api/agentModels.js';
import type { ModelCatalogReply } from '../api/generated.js';
import { ModelPicker } from './ModelPicker.js';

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

  it('formats context sizes and ages', () => {
    expect(contextText(128000)).toBe('128k');
    expect(contextText(1_048_576)).toBe('1M');
    expect(agoText(0, 3 * 3_600_000)).toBe('3 h ago');
    expect(agoText(0, 10_000)).toBe('just now');
  });

  it('renders one list with context, provider filter and the current model marked', () => {
    const html = renderToStaticMarkup(
      <ModelPicker current={{ provider: 'openrouter', model: 'a/alpha' }} models={null} locked={false} onPick={() => undefined} initial={catalog} nowMs={0} />,
    );
    expect(html).toContain('role="listbox"');
    expect(html).toMatch(/aria-selected="true"[^>]*><span class="model-row-id">a\/alpha</);
    expect(html).toContain('128k');
    expect(html).toMatch(/role="tab"[^>]*>All</);
    expect(html).toContain('updated just now');
  });

  it('browses without picking on the Providers page, marking the default', () => {
    const html = renderToStaticMarkup(<ModelPicker current={{ provider: 'openrouter', model: 'b/beta' }} models={null} locked initial={catalog} nowMs={0} />);
    expect(html).not.toContain('<button role="option"');
    expect(html).toMatch(/class="model-row browse on"><span class="model-row-id">b\/beta<\/span><span class="model-row-meta">default<\/span>/);
    expect(html).toContain('placeholder="Search 3 models"');
  });
});
