//! Connor group (#269): requests, check, scope, permissions (#848), fleet, schedule (#784).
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
        "Shows the `permissions` mode (`auto` runs commands without asking, `ask` asks), where it comes from, and your command rules in order (first match wins: `allow`, `ask` or `deny` for an argv prefix such as `git push`), from `~/.connor/permissions.jsonc`. Plan mode, rule files, a command without the sandbox and the turn-end gate still ask in every mode. Change them in the web UI: Settings > Permissions.",
    )
    .read_only()
    .tui_only(),
    CommandSpec::new(
        "fleet",
        CommandGroup::Connor,
        "Every thread that needs you or works, with approve, deny, diff and open",
    )
    .details(
        "The Fleet / Needs-You board: blocked, error, done and working threads (delegated ones under their parent) with goal, scope, provider and model, the pending request, the files changed and stalled runs. Terminal: Enter opens a thread, `a` approves its request once, `d` denies it, `v` shows its diff. Web: the board in the center pane with Approve once, Deny, Diff and Open.",
    )
    .read_only(),
    CommandSpec::new(
        "schedule",
        CommandGroup::Connor,
        "Scheduled runs: list, add, edit, pause, resume or delete a timer",
    )
    .args(&[ArgSpec::optional(
        "add|edit|pause|resume|rm …",
        ArgKind::Text,
    )])
    .details(
        "User timers (#784). `/schedule` lists them. `/schedule add <name> | <timer> | <prompt>` adds one for the open thread's scope (or the repo root); a timer is `every 30m`, `every 2h`, `daily 09:00` or `weekly mon 09:00` (local time, at least 15 minutes apart). `/schedule edit <id|name> name|timer|scope|prompt <value>`, `/schedule pause|resume|rm <id|name>`. Only `connor serve` runs them: each due run starts a new thread, marked scheduled in Fleet; a due time missed while the server is down is skipped. The web Settings page and `connor schedule` edit the same list.",
    )
    .tui_only(),
];
