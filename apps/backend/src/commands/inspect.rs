//! Inspect group (#263 P1): mcp, hooks, spec, components, feedback, goal, rename.
//!
//! The views only read. `/mcp restart`, `/spec edit` and a pick in `/components` act, so
//! each action that changes a thread waits for a run to end. `/goal`
//! with text and `/rename` change the thread header (a new header record; the last one
//! wins).

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "mcp",
        CommandGroup::Inspect,
        "List this thread's MCP servers and their tools; restart one",
    )
    .args(&[ArgSpec::optional("restart <name>", ArgKind::Text)])
    .details(
        "Lists the MCP servers from `.connor.jsonc` `mcp` (root → the thread's scope) with their state: running, starting, stopped (not started yet: servers start with the thread's first run in this process) or failed (with the last start error). Running servers list the tools the model sees. Without a thread it lists the servers a new thread gets. `/mcp restart <name>` stops the server and starts it again from the current config.",
    )
    .needs_thread_but(&[""])
    .read_only(),
    CommandSpec::new(
        "hooks",
        CommandGroup::Inspect,
        "List this thread's hooks and the last result of each",
    )
    .details(
        "Lists the hooks from `.connor.jsonc` `hooks` (root → the thread's scope): event, command, tools filter and the folder that lists it, with the last result in this process (blocked, context, failed or ok), when it ran and a short text. Without a thread it lists the hooks a new thread gets.",
    )
    .read_only(),
    CommandSpec::new(
        "spec",
        CommandGroup::Inspect,
        "Show the `.connor.md` of this thread's component, or the one named",
    )
    .args(&[ArgSpec::optional("component | edit [component]", ArgKind::Text)])
    .details(
        "Shows the component's `.connor.md`: the notes and the ```connor block (`uses`, `never`, `allow`, `flow`). Without a name, the component that holds the thread's scope. `/spec edit [component]` opens it in Connor's own vim editor (`:w` saves, `:q` quits, `:wq` does both); a save reports the C0008 problems of the block, if any.",
    )
    .read_only(),
    CommandSpec::new(
        "components",
        CommandGroup::Inspect,
        "List the components; start a thread in one",
    )
    .details(
        "Lists every folder with a `.connor.jsonc`: folder, title, one-liner, and the findings in its `.connor.jsonc` and `.connor.md` files. Enter (or \"New thread here\") starts a new thread scoped to the component.",
    )
    .read_only(),
    CommandSpec::new(
        "feedback",
        CommandGroup::Inspect,
        "Show the latest decisions in the local feedback log",
    )
    .details(
        "The feedback log (`feedback/decisions.jsonl` in `~/.connor/repos/<repo>/`, local only) keeps each human decision on a machine suggestion: inferred edges, review answers and agent permissions. Shows the counts by source and decision, and the last 20 records.",
    )
    .read_only(),
    CommandSpec::new("pwd", CommandGroup::Inspect, "Show the working directory")
        .details("Show the full path of the active checkout or thread worktree.")
        .read_only(),
    CommandSpec::new("branch", CommandGroup::Inspect, "Show the Git branch")
        .details("Show the current branch of the active checkout or thread worktree.")
        .read_only(),
    CommandSpec::new("goal", CommandGroup::Inspect, "Show or change the thread's goal")
        .args(&[ArgSpec::optional("text", ArgKind::Text)])
        .details(
            "The goal goes to the model with every turn. `/goal <text>` changes it from the next model call; the thread log keeps the old one.",
        )
        .needs_thread(),
    CommandSpec::new(
        "rename",
        CommandGroup::Inspect,
        "Give the thread a title for thread lists",
    )
    .args(&[ArgSpec::required("title", ArgKind::Text)])
    .details(
        "The title is only for thread lists and trees; the model does not see it. Without a title, lists show the goal, else the first message. `/rename -` removes the title.",
    )
    .needs_thread(),
];
