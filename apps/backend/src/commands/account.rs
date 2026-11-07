//! Account group (#263 P2): provider keys for this process, archive and delete threads,
//! terminal setup.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "providers",
        CommandGroup::Account,
        "List providers: where each key comes from, models, the default",
    )
    .details(
        "For anthropic, openai and openrouter: whether the key comes from the environment variable or from `/login`, the curated models, and which provider has the server's default model. Keys are never shown.",
    )
    .read_only(),
    CommandSpec::new(
        "login",
        CommandGroup::Account,
        "Set an API key for this process only (kept in memory)",
    )
    .args(&[ArgSpec::required("provider", ArgKind::Text)])
    .details(
        "`/login anthropic|openai|openrouter` asks for the key in a masked field. The key stays in memory for this Connor process only: it is never written to disk, never logged and never shown again, and it is gone when Connor stops. It replaces the provider's environment key and threads use it from their next request. OAuth sign-in is not offered: the ChatGPT/Codex device sign-in gives a token for a different endpoint, not an API key.",
    ),
    CommandSpec::new(
        "logout",
        CommandGroup::Account,
        "Forget the /login key of a provider",
    )
    .args(&[ArgSpec::required("provider", ArgKind::Text)])
    .details(
        "Only a `/login` key can be cleared. A key from the environment (ANTHROPIC_API_KEY, OPENAI_API_KEY, OPENROUTER_API_KEY) stays until you unset it and restart Connor.",
    ),
    CommandSpec::new(
        "archive",
        CommandGroup::Account,
        "Hide this thread from thread lists (`/archive off` shows it again)",
    )
    .args(&[ArgSpec::optional("off|show|hide", ArgKind::Text)])
    .details(
        "`/archive` hides the open thread from thread lists; its log, worktree and branch stay. `/archive off` shows it again. `/archive show` lists archived threads too (marked archived); `/archive hide` hides them again.",
    ),
    CommandSpec::new(
        "delete",
        CommandGroup::Account,
        "Delete this thread and its worktree folder (asks first; the branch stays)",
    )
    .args(&[ArgSpec::optional("--force", ArgKind::Text)])
    .details(
        "Asks for a confirmation, then deletes the thread log and removes the thread's worktree folder. The branch `connor/<id>` is kept (merge it or delete it with git). Refused with uncommitted changes in the worktree unless `--force`, during a run, and for a delegated thread (it shares its parent's worktree: delete the parent, which deletes its delegated threads too, or archive it).",
    )
    .needs_thread(),
    CommandSpec::new(
        "terminal-setup",
        CommandGroup::Account,
        "Make Shift+Enter add a new line in this terminal",
    )
    .details(
        "Finds the terminal (iTerm2, Apple Terminal, WezTerm, Kitty, Alacritty, Ghostty, VS Code) and shows the setting that makes Shift+Enter send Esc+Enter, which the input reads as a new line (like Alt+Enter). For Kitty, Alacritty and Ghostty it can add the line to the config file after you confirm, with a backup first; for the others it prints what to change. Alt+Enter and Ctrl+J always add a new line.",
    )
    .tui_only()
    .read_only(),
];

#[cfg(test)]
mod tests {
    use super::super::{CommandHelpers, CommandLine, Surface};
    use super::*;

    #[test]
    fn account_commands_parse_on_their_surfaces() {
        for name in [
            "providers",
            "login",
            "logout",
            "archive",
            "delete",
            "terminal-setup",
        ] {
            assert_eq!(
                CommandHelpers::find(name).unwrap().group,
                CommandGroup::Account
            );
        }
        let Ok(CommandLine::Command(cmd)) = CommandHelpers::parse("/login openai", Surface::Web)
        else {
            panic!("not a command");
        };
        assert_eq!(cmd.arg(0), Some("openai"));
        assert!(CommandHelpers::parse("/login", Surface::Tui).is_err());
        assert!(CommandHelpers::parse("/terminal-setup", Surface::Web).is_err());
        assert!(CommandHelpers::find("delete").unwrap().needs_thread);
        assert!(!CommandHelpers::find("archive").unwrap().needs_thread);
        assert!(CommandHelpers::find("providers").unwrap().read_only);
    }
}
