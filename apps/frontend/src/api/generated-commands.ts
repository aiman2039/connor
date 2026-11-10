// Generated from the Rust API types by `CONNOR_UPDATE_CONTRACTS=1 cargo test -p connor-backend contract`.
// Do not edit: `cargo test` fails when this file is stale.

/**
 * One custom command file.
 */
export type CustomCommand = { 
/**
 * The file stem, without the `/`.
 */
name: string, 
/**
 * One line for popups and `/help`; empty when the file gives none.
 */
description: string, 
/**
 * What to type after the name (`<file> [focus]`); shown in usage lines.
 */
argumentHint: string | null, 
/**
 * `provider/model`: the thread switches to it before the prompt is sent.
 */
model: string | null, 
/**
 * Repo-relative component folder to run in; a different scope starts a new thread.
 */
scope: string | null, 
/**
 * The prompt template (the file without its frontmatter).
 */
template: string, 
/**
 * Repo-relative path of the file.
 */
source: string, };
