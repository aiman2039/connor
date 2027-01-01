//! Account group (#263 P2): provider keys for this process.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new(
        "providers",
        CommandGroup::Account,
        "List providers: where each key comes from, models, the default",
    )
    .details(
        "For anthropic, openai and openrouter: whether the key comes from the environment variable or from `/login`, the curated models, and which provider has the default model. Keys are never shown.",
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
];

#[cfg(test)]
mod tests {
    use super::super::{CommandHelpers, CommandLine, Surface};
    use super::*;

    #[test]
    fn account_commands_parse_on_their_surfaces() {
        for name in ["providers", "login", "logout"] {
            assert_eq!(
                CommandHelpers::find(name).unwrap().group,
                CommandGroup::Account
            );
        }
        let Ok(CommandLine::Command(cmd)) = CommandHelpers::parse("/login openai", Surface::Tui)
        else {
            panic!("not a command");
        };
        assert_eq!(cmd.arg(0), Some("openai"));
        assert!(CommandHelpers::parse("/login", Surface::Tui).is_err());
        assert!(CommandHelpers::find("providers").unwrap().read_only);
    }
}
