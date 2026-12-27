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
        "Agents file a change request instead of editing another component. `/requests` lists the open ones (component, title, from which thread). `/requests accept <id>` opens it as a new thread scoped to the component and switches to it; `/requests dismiss <id>` closes it. In the list: Enter accepts, `d` dismisses.",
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
        "Shows the `permissions` mode (`auto` runs commands without asking, `ask` asks), where it comes from, and your command rules in order (first match wins: `allow`, `ask` or `deny` for an argv prefix such as `git push`), from `~/.connor/permissions.jsonc`. Plan mode, rule files, a command without the sandbox and the turn-end gate still ask in every mode. Edit `~/.connor/permissions.jsonc` to change them.",
    )
    .read_only(),
    CommandSpec::new(
        "fleet",
        CommandGroup::Connor,
        "Every thread that needs you or works, with approve, deny, diff and open",
    )
    .details(
        "The Fleet / Needs-You board: blocked, error, done and working threads (delegated ones under their parent, recursively) with goal, scope, provider and model, the pending request, the files changed and stalled runs. Enter opens a thread, `a` approves its request once, `d` denies it, `v` shows its diff, `s` twice stops a lead's working children, `S` twice stops the lead and its children, `r` resumes an interrupted wait.",
    )
    .read_only(),
];
