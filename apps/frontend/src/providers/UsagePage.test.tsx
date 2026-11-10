import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';

import type { UsageLogEntry, UsageReport } from '../api/types.js';
import { UsagePage } from './UsagePage.js';

const log = (id: string, inputTokens: number, estimated?: boolean): UsageLogEntry => ({
  id,
  estimated,
  timestampMs: 1,
  model: 'openai/gpt-5',
  source: 'test',
  scopeFolder: 'apps/cli',
  inputTokens,
  outputTokens: inputTokens + 1,
  cachedTokens: inputTokens + 2,
  injectedAgentsFiles: [],
  compiledSystemPrompt: '',
});

/** The text of each number cell, in page order. */
const numbers = (html: string) => [...html.matchAll(/<td class="num"[^>]*>([^<]*)<\/td>/g)].map((m) => m[1]);

describe('usage page', () => {
  it('marks the figures of an estimated turn with ~ and leaves reported figures bare', () => {
    const totals = { requests: 2, inputTokens: 30, cachedTokens: 34, outputTokens: 32 };
    const html = renderToStaticMarkup(<UsagePage totals={totals} logs={[log('a', 10, false), log('b', 20)]} />);
    // Row a is reported by the provider; row b has no `estimated: false`, so it is an estimate.
    expect(numbers(html)).toEqual(['10', '12', '11', '~20', '~22', '~21']);
    expect(html).toContain('1 of 2 turns are estimates');
    // A total that holds an estimate is itself an estimate.
    expect(html).toContain('<b>~30</b>');

    const reported = renderToStaticMarkup(<UsagePage totals={totals} logs={[log('a', 10, false)]} />);
    expect(reported).not.toContain('~');
    expect(reported).not.toContain('estimate');
  });

  it('shows n/a, never a number, for an instance without token counts or without a price', () => {
    const report: UsageReport = {
      pricesAsOf: '2026-11-10',
      instances: [
        { instance: 'cli:claude', model: 'opus', threads: 3, usage: null, cost: { tokensReported: false, microUsd: null, priceSource: null } },
        {
          instance: 'openai',
          model: 'unpriced',
          threads: 1,
          usage: { input_tokens: 1000, output_tokens: 200, cache_read_tokens: 50, cache_write_tokens: 0 },
          cost: { tokensReported: true, microUsd: null, priceSource: null },
        },
      ],
      totalMicroUsd: 0,
      unpricedThreads: 4,
      prices: [],
    } as UsageReport;
    const html = renderToStaticMarkup(<UsagePage totals={{}} logs={[]} threads={report} />);
    const cells = numbers(html);
    // threads, input, cached, output, cost.
    expect(cells.slice(0, 5)).toEqual(['3', 'n/a', 'n/a', 'n/a', 'n/a']);
    expect(cells.slice(5, 9)).toEqual(['1', '1.0k', '50', '200']);
    expect(cells[9]).toBe('n/a');
    expect(html).toContain('Total (4 threads without an estimate)');
  });
});
