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

/**
 * What an argument names, so a surface can offer a picker for it.
 */
export type CommandArgKind = "text" | "thread" | "model" | "component" | "path" | "command";

export type CommandArg = { name: string, kind: CommandArgKind, required: boolean, };

/**
 * Where `/help` lists a command. One group per file in this module.
 */
export type CommandGroup = "thread" | "model" | "history" | "worktree" | "connor" | "inspect" | "input" | "mode" | "setup" | "review" | "account";

/**
 * The surfaces that offer a command.
 */
export type Surfaces = { tui: boolean, web: boolean, };

/**
 * One command. Build entries with [`CommandSpec::new`] and the `const` setters.
 */
export type CommandSpec = { 
/**
 * Without the `/`.
 */
name: string, aliases: Array<string>, args: Array<CommandArg>, 
/**
 * One line for popups and `/help`.
 */
summary: string, 
/**
 * More text for `/help <command>`; may be empty.
 */
details: string, group: CommandGroup, surfaces: Surfaces, 
/**
 * Needs an open thread.
 */
needsThread: boolean, 
/**
 * Does not change a thread, so it also runs while a run is in progress.
 */
readOnly: boolean, };

/**
 * A group and its `/help` heading, in catalog order.
 */
export type GroupView = { id: CommandGroup, label: string, };

/**
 * The custom commands for one scope, and why files were skipped.
 */
export type CustomCommandSet = { 
/**
 * Sorted by name.
 */
commands: Array<CustomCommand>, warnings: Array<string>, };

/**
 * `GET /api/commands`.
 */
export type CommandCatalog = { groups: Array<GroupView>, commands: Array<CommandSpec>, 
/**
 * Custom commands of the thread's scope (`?thread=`), else of the repo root.
 */
custom: CustomCommandSet, };
