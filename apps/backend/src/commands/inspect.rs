//! Inspect group (#263 P1): mcp, hooks, spec, components, claims (web), feedback, goal,
//! rename.
//!
//! The views only read. `/mcp restart`, `/spec edit` and a pick in `/components` act, so
//! each surface makes the actions that change a thread wait for a run to end. `/goal`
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
        "Lists the MCP servers from `.connor.jsonc` `mcp` (root → the thread's scope) with their state: running, starting, stopped (not started yet: servers start with the thread's first run in this process) or failed (with the last start error). Running servers list the tools the model sees. `/mcp restart <name>` stops the server and starts it again from the current config.",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "hooks",
        CommandGroup::Inspect,
        "List this thread's hooks and the last result of each",
    )
    .details(
        "Lists the hooks from `.connor.jsonc` `hooks` (root → the thread's scope): event, command, tools filter and the folder that lists it, with the last result in this process (blocked, context, failed or ok), when it ran and a short text.",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "spec",
        CommandGroup::Inspect,
        "Show the `.connor.md` of this thread's component, or the one named",
    )
    .args(&[ArgSpec::optional("component | edit [component]", ArgKind::Text)])
    .details(
        "Shows the component's `.connor.md`: the notes and the ```connor block (`uses`, `never`, `allow`, `flow`). Without a name, the component that holds the thread's scope. The web UI opens it in the file editor. In the terminal UI, `/spec edit [component]` opens it in `$VISUAL` / `$EDITOR`, saves it and reports the C0008 problems of the block, if any.",
    )
    .read_only(),
    CommandSpec::new(
        "components",
        CommandGroup::Inspect,
        "List the components; start a thread in one",
    )
    .details(
        "Lists every folder with a `.connor.jsonc`: folder, title, one-liner, and the findings in its `.connor.jsonc` and `.connor.md` files. Enter (or \"New thread here\") starts a new thread scoped to the component. The web UI can also show it on the chart.",
    )
    .read_only(),
    CommandSpec::new(
        "claims",
        CommandGroup::Inspect,
        "Show every spec claim and its place on the chart",
    )
    .details(
        "Opens the Claims tab beside the inspector: every claim of the last `connor check` with its verdict and where it is on the chart (drawn, rolled into a card, or hidden by a filter), with filters for verdict, kind, component and placement. Select goes to a drawn claim; Show undoes the filter that hides one.",
    )
    .web_only()
    .read_only(),
    CommandSpec::new(
        "feedback",
        CommandGroup::Inspect,
        "Show the latest decisions in the local feedback log",
    )
    .details(
        "The feedback log (`.connor-state/feedback/decisions.jsonl`, local only) keeps each human decision on a machine suggestion: inferred edges, review answers and agent permissions. Shows the counts by source and decision, and the last 20 records.",
    )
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
