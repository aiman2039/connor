//! Mode group (#263 P1): plan mode and `!cmd`.
//!
//! `!cmd` is not a slash command: a line that starts with `!` runs the rest as a command
//! for the thread ([`ShellHelpers::parse`]). It goes through the agent's command gate
//! (plan mode, allowlist or approval, OS sandbox) and its output becomes a `[command]`
//! note for the next model call.

use super::{ArgKind, ArgSpec, CommandGroup, CommandSpec};

pub(super) const COMMANDS: &[CommandSpec] = &[CommandSpec::new(
    "plan",
    CommandGroup::Mode,
    "Toggle plan mode: the agent reads and proposes, it does not change files",
)
.args(&[ArgSpec::optional("on|off|edit|approve", ArgKind::Text)])
.details(
    "Without an argument it toggles. In plan mode the agent may read files, list folders, load rules, keep its todo list, and run commands that only read files (git status/diff/log/show, rg, ls, cargo fmt --check); nothing that compiles or runs project code. Writes, request_change, delegate, MCP tools and other commands are refused without asking, and the model is told to propose a plan instead. `!cmd` follows the same rule. Saved on the thread. Shift+Tab in the terminal UI input toggles it. `/plan approve` turns it off and starts the agent's plan.",
)];

/// A line that starts with `!`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellLine {
    /// `!cmd args`: the argv to run.
    Command(Vec<String>),
    /// `!!text` is the message `!text`.
    Message(String),
}

pub struct ShellHelpers;

impl ShellHelpers {
    /// `None` when `input` does not start with `!`. The rest is split like a shell
    /// splits words (quotes, backslash escapes), but no shell runs: no pipes, globs or
    /// variables.
    pub fn parse(input: &str) -> Option<Result<ShellLine, String>> {
        let body = input.trim_start().strip_prefix('!')?;
        if body.starts_with('!') {
            return Some(Ok(ShellLine::Message(body.to_string())));
        }
        Some(match shlex::split(body) {
            None => Err("`!`: a quote is not closed".to_string()),
            Some(argv) if argv.is_empty() => {
                Err("type a command after `!` (`!!` sends a `!`)".to_string())
            }
            Some(argv) => Ok(ShellLine::Command(argv)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bang_lines_split_like_a_shell_without_one() {
        assert_eq!(ShellHelpers::parse("hello"), None);
        assert_eq!(
            ShellHelpers::parse("  !git log -n 2 --format='%h %s'"),
            Some(Ok(ShellLine::Command(vec![
                "git".into(),
                "log".into(),
                "-n".into(),
                "2".into(),
                "--format=%h %s".into(),
            ])))
        );
        assert_eq!(
            ShellHelpers::parse("!rg \"a b\" | wc"),
            Some(Ok(ShellLine::Command(vec![
                "rg".into(),
                "a b".into(),
                "|".into(),
                "wc".into(),
            ])))
        );
        assert_eq!(
            ShellHelpers::parse("!!important"),
            Some(Ok(ShellLine::Message("!important".into())))
        );
        assert!(ShellHelpers::parse("!").unwrap().is_err());
        assert!(ShellHelpers::parse("!echo 'open").unwrap().is_err());
    }
}
