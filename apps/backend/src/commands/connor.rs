//! Connor group (#269): requests, check, scope, permissions (#848), fleet.
//!
//! All three only read until the user picks an action. `/requests accept` opens a new
//! thread and `/scope revoke` changes the open thread, so each surface makes those two
//! wait for a run to end.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "requests",
        CommandGroup::Connor,
        "List open change requests; accept or dismiss one",
    )
    .args(&[ArgSpec::optional("accept|dismiss <id>", ArgKind::Text)])
    .details(
        "Agents file a change request instead of editing another component. `/requests` lists the open ones (component, title, from which thread). `/requests accept <id>` opens it as a new thread scoped to the component and switches to it; `/requests dismiss <id>` closes it. In the list, Enter on a request asks which.",
    )
    .read_only(),
    CommandSpec::new(
        "check",
        CommandGroup::Connor,
        "Run `connor check` for this thread's component, or the one named",
    )
    .args(&[ArgSpec::optional("component", ArgKind::Component)])
    .details(
        "Runs every stage of `connor check` and shows the findings of the component that holds the thread's scope (or the named component folder) and of the components inside it: code, message, file:line, help. Enter on a finding opens the file at that line. The first run can take a while (code index).",
    )
    .read_only(),
    CommandSpec::new(
        "scope",
        CommandGroup::Connor,
        "Show the scope and what \"allow always\" remembered; revoke one",
    )
    .args(&[ArgSpec::optional("revoke <item>", ArgKind::Text)])
    .details(
        "Shows the thread's scope, the components from the root down to it, what the agent may write without asking, and the remembered approvals (folders, commands, MCP tools). `/scope revoke <item>` forgets one (its number in the list, or its text); revoking a folder narrows the scope back. The scope widens only when you choose \"allow always\" on a write.",
    )
    .needs_thread()
    .read_only(),
    CommandSpec::new(
        "permissions",
        CommandGroup::Connor,
        "Show the permissions mode and your command rules",
    )
    .details(
        "Shows the `permissions` mode (`auto` runs commands without asking, `ask` asks), where it comes from, and your command rules in order (first match wins: `allow`, `ask` or `deny` for an argv prefix such as `git push`), from `~/.connor/permissions.jsonc`. Auto mode permits component spec edits. Plan mode, owner review fields and the turn-end gate still apply. Pick the mode in the list; edit the file to change the rules.",
    )
    .read_only(),
    CommandSpec::new(
        "fleet",
        CommandGroup::Connor,
        "Every thread that needs you or works; send one a message",
    )
    .args(&[ArgSpec::optional(
        "send <thread or component> <message>",
        ArgKind::Text,
    )])
    .details(
        "Opens the Threads view: every thread, first the ones that need you with what they wait for, then the working ones, then the rest (delegated ones under their parent). Type to filter, Enter opens a thread, `/` shows what else can be done with it: answer its request once, see its changes, go on with an interrupted wait, stop the threads a lead started, rename, hide or delete it. The threads of a lead show under it with their state, component, what they do now, speed, cost and changed files. `/fleet send <thread or component> <message>` sends a message to one: it reads it after its current step; an agent CLI (Claude, Codex) reads it when its turn ends; a thread that does not work starts a run with it.",
    )
    .read_only(),
];
