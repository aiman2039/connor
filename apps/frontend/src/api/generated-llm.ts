// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

export type Provider = "openai" | "anthropic" | "openrouter";

export type Usage = { input_tokens: number, output_tokens: number, cache_read_tokens: number, cache_write_tokens: number, };

/**
 * A rate limit a provider reported. Kept in the thread's state record until its next run.
 */
export type RateLimit = { 
/**
 * The HTTP status, when the limit came from an HTTP reply (429).
 */
status?: number, 
/**
 * When the limit resets, in ms since the epoch; `None` = the provider did not say.
 */
reset_ms?: number, 
/**
 * When the limit was hit, in ms since the epoch.
 */
at_ms: number, 
/**
 * What the provider said, on one line, cut to 300 characters.
 */
message: string, };

/**
 * A provider (or a named API instance of it) and a model id of that provider.
 */
export type ModelChoice = { provider: Provider, model: string, 
/**
 * A named API instance of the provider (`work` in `openrouter:work`); `None` = the
 * provider's own key.
 */
instance?: string, };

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
configDir: string, 
/**
 * A CLI instance's last reported 5-hour and weekly quota windows (#669); set by the
 * routes from the repo's `.connor-state`, `None` for an API instance.
 */
quota?: CliQuota, };

/**
 * One quota window as the adapter reported it.
 */
export type QuotaWindow = { 
/**
 * The adapter's name for the window (`five_hour`, `seven_day`, `seven_day_opus`).
 */
kind: string, 
/**
 * The share used, exactly as reported (the SDK's `utilization`); `None` = not sent.
 */
utilization?: number, 
/**
 * When the window resets (ms since the epoch); `None` = not sent.
 */
resetsAtMs?: number, 
/**
 * The adapter's status word (`allowed`, `allowed_warning`, `rejected`).
 */
status?: string, 
/**
 * When Connor saw this report (ms since the epoch).
 */
seenMs: number, };

/**
 * A CLI instance's last known quota: the 5-hour and weekly windows, each `None` (n/a)
 * until the adapter has reported it.
 */
export type CliQuota = { fiveHour?: QuotaWindow, 
/**
 * The `seven_day` window, else the last per-model weekly window.
 */
weekly?: QuotaWindow, 
/**
 * Every window seen, by kind (`seven_day_opus` next to `seven_day`).
 */
windows: { [key in string]: QuotaWindow }, };

/**
 * How an instance runs.
 */
export type InstanceDriver = "claude-cli" | "codex-cli" | "opencode-cli" | "anthropic-api" | "openai-api" | "openrouter-api";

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

export type StopReason = "end_turn" | "tool_use" | "max_tokens" | { "refusal": string };

/**
 * One model of a provider's list.
 */
export type CatalogModel = { id: string, 
/**
 * The provider's display name, when it gives one.
 */
name?: string, 
/**
 * Context window in tokens, when the provider gives it (OpenRouter).
 */
context?: number, };
