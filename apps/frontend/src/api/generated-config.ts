// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * `CONNOR_NOTIFY`: unset, `on` or `all` = every kind; `off` = none (quiet mode); else a
 * comma list of kinds, `blocked` (waits for an approval) and `done` (a run finished or
 * failed). `CONNOR_NOTIFY_OS=on` (or the setting `notify.os`) adds macOS notifications
 * from `connor serve`.
 */
export type NotifySettings = { blocked: boolean, done: boolean, 
/**
 * `connor serve` also shows a macOS notification (through `osascript`).
 */
os: boolean, };

/**
 * A key that the managed file locks, for a UI that offers other values.
 */
export type SettingLock = { key: string, value: string, 
/**
 * `locked by managed settings (<file>)`.
 */
reason: string, };

export type ToggleDef = { id: string, label: string, desc: string, prompt: string, defaultOn: boolean, };

export type ModelOverride = { provider: string, model: string, };

export type HarnessConfig = { rules: Array<string>, skills: Array<string>, hooks: Array<string>, source: string, 
/**
 * The model for this request; absent means the server's default.
 */
model?: ModelOverride, };
