import { describe, expect, it } from 'vitest';

import { costDetail, dollars, usageShort } from './cost.js';

const usage = (output: number) => ({ input_tokens: 1_000, output_tokens: output, cache_read_tokens: 200, cache_write_tokens: 0 });

describe('cost', () => {
  it('formats dollars like connor usage', () => {
    expect(dollars(0)).toBe('$0.00');
    expect(dollars(4_000)).toBe('<$0.01');
    expect(dollars(420_000)).toBe('~$0.42');
    expect(dollars(123_456_789)).toBe('~$123');
  });

  it('shows n/a for a CLI instance and nothing for an unused thread', () => {
    expect(usageShort(usage(0), { tokensReported: false, microUsd: null, priceSource: null })).toBe('tokens n/a');
    expect(usageShort({ input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, cache_write_tokens: 0 }, undefined)).toBeNull();
    expect(usageShort(usage(10_000), { tokensReported: true, microUsd: 420_000, priceSource: 'built-in 2026-11-10' })).toBe('11.2k tok · ~$0.42');
    expect(usageShort(usage(10), { tokensReported: true, microUsd: null, priceSource: null })).toBe('1.2k tok · cost n/a');
  });

  it('names the price source and its date, or why there is no estimate', () => {
    expect(costDetail({ tokensReported: true, microUsd: 420_000, priceSource: 'built-in 2026-11-10' }, 'm')).toBe(
      '~$0.42 est. (price: built-in 2026-11-10; an estimate, not a bill)',
    );
    expect(costDetail({ tokensReported: true, microUsd: null, priceSource: null }, 'gpt-x')).toContain('`prices.gpt-x`');
    expect(costDetail({ tokensReported: false, microUsd: null, priceSource: null }, 'm')).toContain('reports no tokens');
  });
});
