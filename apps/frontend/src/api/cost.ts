import type { CostEstimate, TokenUsage } from './types.js';

/** `~$0.42`, `~$123`, `<$0.01`, `$0.00` from millionths of a US dollar (same as `connor usage`). */
export function dollars(micro: number): string {
  if (micro === 0) return '$0.00';
  if (micro < 10_000) return '<$0.01';
  const usd = micro / 1_000_000;
  return usd >= 100 ? `~$${usd.toFixed(0)}` : `~$${usd.toFixed(2)}`;
}

/** `12.3k`, `1.2M`, `950`. */
export function shortTokens(n: number): string {
  if (n < 1_000) return String(n);
  if (n < 1_000_000) return `${(n / 1_000).toFixed(1)}k`;
  return `${(n / 1_000_000).toFixed(1)}M`;
}

/** Every token of `u`: input, cache reads and writes, output. */
export function totalTokens(u: TokenUsage): number {
  return u.input_tokens + u.cache_read_tokens + u.cache_write_tokens + u.output_tokens;
}

/** A thread row's usage: `12.3k tok · ~$0.04`, or null when there is no figure to show
 * (no token use yet, or a CLI instance, which reports no tokens). */
export function usageShort(usage: TokenUsage | undefined, cost: CostEstimate | undefined): string | null {
  if (cost && !cost.tokensReported) return null;
  if (!usage || totalTokens(usage) === 0) return null;
  const tokens = `${shortTokens(totalTokens(usage))} tok`;
  return cost?.microUsd != null ? `${tokens} · ${dollars(cost.microUsd)}` : `${tokens} · cost n/a`;
}

/** Why the figure is what it is, for a tooltip or the status view. */
export function costDetail(cost: CostEstimate, model: string): string {
  if (!cost.tokensReported) return 'n/a: this CLI instance reports no tokens';
  if (cost.microUsd == null || !cost.priceSource) return `n/a: no price for \`${model}\`; set \`prices.${model}\` in the settings`;
  return `${dollars(cost.microUsd)} est. (price: ${cost.priceSource}; an estimate, not a bill)`;
}
