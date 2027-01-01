//! The `permissions` setting (#848): whether a call that needs approval asks the user.
//!
//! `auto` (the default) runs commands, MCP tool calls and writes outside the scope without
//! asking, and also a command the sandbox stopped (it runs without the sandbox, unless an
//! `ask` rule names it). `ask` stops for each one. In both modes plan mode and the
//! turn-end gate stop. The API snapshot and local settings still ask. Component specs
//! and tests behind a `holds` statement ask only in `ask`.

use super::rules::{CommandRules, ModeSetting, RuleAction};
use super::tools::Approval;

/// The variable of the `permissions` setting. Read from the managed file, the variable
/// and the user file only: a repo cannot give itself `auto`.
pub const PERMISSIONS_ENV: &str = "CONNOR_PERMISSIONS";

/// How a write outside the scope is named in its approval text.
pub(super) const OUTSIDE_SCOPE: &str = "is outside the active scope";

/// How a write that changes a test behind a `holds` statement is named in its approval text.
pub(super) const EVIDENCE_TEST: &str = "holds the test that proves";
/// In the reason of a component file write that `auto` does not allow.
pub(super) const USER_ONLY: &str = "only you can allow this";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionMode {
    /// Run without asking, except the protected cases.
    #[default]
    Auto,
    /// Ask for each call that needs approval.
    Ask,
}

impl PermissionMode {
    /// The mode from the setting's value: unset or `auto` (also `on`, `yolo`) = `Auto`,
    /// `ask` (also `off`) = `Ask`. Any other value asks, with a warning.
    pub fn of(value: Option<&str>) -> Self {
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("" | "auto" | "on" | "true" | "yolo") => Self::Auto,
            Some("ask" | "off" | "false") => Self::Ask,
            Some(other) => {
                tracing::warn!("`permissions` = `{other}` is not `auto` or `ask`; using `ask`");
                Self::Ask
            }
        }
    }

    /// The setting's value for this mode.
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
        }
    }

    /// The mode of this process: the managed file, the variable, `~/.connor/permissions.jsonc`,
    /// then `~/.connor/settings.jsonc` ([`ModeSetting::resolve`]).
    pub fn current() -> Self {
        ModeSetting::resolve().mode
    }

    /// `true` when `approval` runs without asking: in `Auto`, a command no `ask` rule
    /// matches (also a command that the sandbox stopped, which then runs without the
    /// sandbox), an MCP tool call, an out-of-scope write, a component spec edit or a change
    /// to a test behind a claim. A change to what a `.connor.jsonc` runs always asks.
    pub fn allows(self, approval: &Approval) -> bool {
        self.allows_with(approval, CommandRules::current)
    }

    /// [`Self::allows`] with the command rules from `rules` (read only for a command).
    fn allows_with(self, approval: &Approval, rules: impl FnOnce() -> CommandRules) -> bool {
        self == Self::Auto
            && match approval {
                Approval::Command { argv } => {
                    rules().decide(argv).map(|hit| hit.action) != Some(RuleAction::Ask)
                }
                // The output decides that the sandbox stopped a command, and a command
                // can print what it wants: an `ask` rule still holds it back, and the
                // built-in rule of a package install.
                Approval::Unsandboxed { argv, .. } => {
                    rules().decide(argv).map(|hit| hit.action) != Some(RuleAction::Ask)
                }
                Approval::Mcp { .. } | Approval::Fetch { .. } => true,
                Approval::Write { path, reason } => {
                    let name = path.rsplit('/').next().unwrap_or_default();
                    name.eq_ignore_ascii_case(crate::spec::SPEC_FILE)
                        || name.eq_ignore_ascii_case(crate::scope::META_FILE)
                            && !reason.contains(USER_ONLY)
                        || reason.contains(OUTSIDE_SCOPE)
                        || reason.contains(EVIDENCE_TEST)
                }
                // Only the user answers a question, also under `permissions: auto`.
                Approval::TurnGate { .. } | Approval::Question { .. } => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::toolbox::rules::CommandRule;
    use serde_json::json;

    #[test]
    fn the_setting_picks_the_mode_and_an_unknown_value_asks() {
        for value in [
            None,
            Some(""),
            Some("auto"),
            Some(" Auto "),
            Some("on"),
            Some("yolo"),
        ] {
            assert_eq!(PermissionMode::of(value), PermissionMode::Auto, "{value:?}");
        }
        for value in [Some("ask"), Some("off"), Some("false"), Some("maybe")] {
            assert_eq!(PermissionMode::of(value), PermissionMode::Ask, "{value:?}");
        }
    }

    #[test]
    fn auto_runs_commands_tools_and_writes_outside_the_scope_but_not_the_protected_cases() {
        let write = |reason: &str| Approval::Write {
            path: "b/x.rs".to_string(),
            reason: reason.to_string(),
        };
        let command = Approval::Command {
            argv: vec!["npm".to_string(), "test".to_string()],
        };
        let mcp = Approval::Mcp {
            server: "docs".to_string(),
            tool: "search".to_string(),
            input: json!({}),
        };
        let outside = write("`b/x.rs` is outside the active scope `a`");
        let unsandboxed = Approval::Unsandboxed {
            argv: vec!["make".to_string()],
            output: String::new(),
        };
        let auto = PermissionMode::Auto;
        assert!(auto.allows(&command) && auto.allows(&mcp) && auto.allows(&outside));
        assert!(auto.allows(&unsandboxed));
        let hooks = Approval::Write {
            path: ".connor.jsonc".to_string(),
            reason: format!("changes `hooks`; {USER_ONLY}"),
        };
        assert!(!auto.allows(&hooks));
        let test = write("`a/t.rs` holds the test that proves a statement; changes need approval");
        assert!(auto.allows(&test) && !PermissionMode::Ask.allows(&test));
        assert!(!PermissionMode::Ask.allows(&unsandboxed));
        for path in ["a/.connor.md", ".connor.jsonc"] {
            let spec = Approval::Write {
                path: path.to_string(),
                reason: "defines the component".to_string(),
            };
            assert!(auto.allows(&spec) && !PermissionMode::Ask.allows(&spec));
        }
        for protected in [
            write("`connor-api.json` is the approved public API; changes need approval"),
            Approval::TurnGate {
                reason: "new findings".to_string(),
            },
            // Only the user answers a question.
            Approval::Question {
                question: "which?".to_string(),
                choices: Vec::new(),
                allow_note: false,
            },
        ] {
            assert!(!auto.allows(&protected), "{protected:?}");
        }
        for approval in [&command, &mcp, &outside] {
            assert!(!PermissionMode::Ask.allows(approval), "{approval:?}");
        }
    }

    #[test]
    fn an_ask_rule_keeps_a_command_asking_in_auto_also_without_the_sandbox() {
        let rule = |prefix: &str, action| CommandRule {
            prefix: prefix.to_string(),
            action,
        };
        let rules = || {
            CommandRules::new(vec![
                rule("git push", RuleAction::Ask),
                rule("npm ci", RuleAction::Allow),
            ])
        };
        let command = |words: &[&str]| Approval::Command {
            argv: words.iter().map(|w| (*w).to_string()).collect(),
        };
        let auto = PermissionMode::Auto;
        assert!(!auto.allows_with(&command(&["git", "push", "origin"]), rules));
        assert!(auto.allows_with(&command(&["git", "fetch"]), rules));
        let unsandboxed = |words: &[&str]| Approval::Unsandboxed {
            argv: words.iter().map(|w| (*w).to_string()).collect(),
            output: "Operation not permitted".to_string(),
        };
        assert!(!auto.allows_with(&unsandboxed(&["git", "push", "origin"]), rules));
        assert!(auto.allows_with(&unsandboxed(&["git", "fetch"]), rules));
        assert!(auto.allows_with(&unsandboxed(&["npm", "ci"]), rules));
    }
}
