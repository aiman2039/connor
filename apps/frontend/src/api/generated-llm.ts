// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

export type Provider = "openai" | "anthropic" | "openrouter";

export type Usage = { input_tokens: number, output_tokens: number, cache_read_tokens: number, cache_write_tokens: number, };

/**
 * A provider and a model id of that provider.
 */
export type ModelChoice = { provider: Provider, model: string, };

/**
 * Whether an instance can start now, and why not (`connor providers`).
 */
export type InstanceStatus = { id: string, driver: InstanceDriver, displayName: string, available: boolean, 
/**
 * Why the instance is unavailable.
 */
reason: string | null, 
/**
 * The adapter that would run.
 */
adapter: string | null, 
/**
 * The account's config folder.
 */
configDir: string, };

/**
 * How an instance runs.
 */
export type InstanceDriver = "claude-cli" | "codex-cli";

/**
 * The estimated cost of some token use.
 */
export type CostEstimate = { 
/**
 * `false` = the provider reports no token counts (a CLI instance): tokens are n/a.
 */
tokensReported: boolean, 
/**
 * Estimated cost in millionths of a US dollar; `None` = n/a (no token counts, or no
 * price for the model).
 */
microUsd: number | null, 
/**
 * Where the price comes from (`built-in 2026-11-10` or a settings file); `None` = no
 * price.
 */
priceSource: string | null, };

/**
 * US dollars per million tokens.
 */
export type ModelPrice = { input: number, output: number, 
/**
 * Cached input read; absent = the input price.
 */
cacheRead?: number | null, 
/**
 * Input written to the cache; absent = the input price.
 */
cacheWrite?: number | null, };

/**
 * One row of the price table.
 */
export type PriceRow = { model: string, price: ModelPrice, 
/**
 * `built-in 2026-11-10`, or the settings file that set it.
 */
source: string, };
