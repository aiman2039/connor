//! Terminal notifications when a run needs the user or finishes: OSC 9 (iTerm2, WezTerm,
//! Ghostty, foot) or OSC 99 (kitty), with tmux passthrough. Text is sanitized: a thread
//! goal can come from the model and must not carry control sequences to the terminal.
//! `CONNOR_NOTIFY=off` turns them off; a terminal that is not known gets none.

use std::io::{IsTerminal, Write, stdout};

use connor_backend::config::EnvFlag;

/// Characters of a notification text.
const MAX_TEXT: usize = 160;

/// The escape sequence a terminal understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotifyKind {
    Osc9,
    Osc99,
}

/// What identifies the terminal.
#[derive(Clone, Debug, Default)]
struct TerminalEnv {
    term_program: String,
    term: String,
    kitty: bool,
}

pub struct TerminalNotify;

impl TerminalNotify {
    /// Tells the user that a run needs them (`paused`) or finished. No output when stdout
    /// is not a terminal, the terminal is not known, or `CONNOR_NOTIFY=off`.
    pub fn run_ended(goal: &str, paused: bool) {
        if EnvFlag::off("CONNOR_NOTIFY") || !stdout().is_terminal() {
            return;
        }
        let Some(kind) = Self::detect(&Self::env()) else {
            return;
        };
        let text = Self::message(goal, paused);
        let tmux = std::env::var_os("TMUX").is_some();
        let sequence = Self::sequence(kind, &text, tmux);
        let mut out = stdout();
        let _ = out.write_all(sequence.as_bytes());
        let _ = out.flush();
    }

    fn env() -> TerminalEnv {
        TerminalEnv {
            term_program: std::env::var("TERM_PROGRAM").unwrap_or_default(),
            term: std::env::var("TERM").unwrap_or_default(),
            kitty: std::env::var_os("KITTY_WINDOW_ID").is_some(),
        }
    }

    fn message(goal: &str, paused: bool) -> String {
        let what = if paused {
            "needs your approval"
        } else {
            "finished"
        };
        let goal = Self::sanitize(goal);
        if goal.is_empty() {
            format!("Connor: a thread {what}")
        } else {
            format!("Connor: {goal} {what}")
        }
    }

    fn detect(env: &TerminalEnv) -> Option<NotifyKind> {
        if env.kitty || env.term == "xterm-kitty" {
            return Some(NotifyKind::Osc99);
        }
        let known = ["iTerm.app", "WezTerm", "ghostty"].contains(&env.term_program.as_str())
            || env.term.starts_with("foot");
        known.then_some(NotifyKind::Osc9)
    }

    fn sequence(kind: NotifyKind, text: &str, tmux: bool) -> String {
        let plain = match kind {
            NotifyKind::Osc9 => format!("\x1b]9;{text}\x07"),
            NotifyKind::Osc99 => format!("\x1b]99;;{text}\x1b\\"),
        };
        if tmux {
            format!("\x1bPtmux;{}\x1b\\", plain.replace('\x1b', "\x1b\x1b"))
        } else {
            plain
        }
    }

    /// Removes control characters (ESC, BEL, newlines, C1), joins words, and cuts to length.
    fn sanitize(text: &str) -> String {
        text.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_TEXT)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_removes_escape_sequences_and_newlines() {
        assert_eq!(
            TerminalNotify::sanitize("hi\x1b]9;boom\x07\nthere"),
            "hi ]9;boom there"
        );
        let long = "x".repeat(MAX_TEXT + 10);
        assert_eq!(TerminalNotify::sanitize(&long).len(), MAX_TEXT);
    }

    #[test]
    fn sequences_for_each_terminal_and_tmux() {
        assert_eq!(
            TerminalNotify::sequence(NotifyKind::Osc9, "hi", false),
            "\x1b]9;hi\x07"
        );
        assert_eq!(
            TerminalNotify::sequence(NotifyKind::Osc99, "hi", false),
            "\x1b]99;;hi\x1b\\"
        );
        assert_eq!(
            TerminalNotify::sequence(NotifyKind::Osc9, "hi", true),
            "\x1bPtmux;\x1b\x1b]9;hi\x07\x1b\\"
        );
    }

    #[test]
    fn detect_reads_the_terminal() {
        let env = |term_program: &str, term: &str, kitty| TerminalEnv {
            term_program: term_program.into(),
            term: term.into(),
            kitty,
        };
        assert_eq!(
            TerminalNotify::detect(&env("iTerm.app", "", false)),
            Some(NotifyKind::Osc9)
        );
        assert_eq!(
            TerminalNotify::detect(&env("", "xterm-kitty", false)),
            Some(NotifyKind::Osc99)
        );
        assert_eq!(
            TerminalNotify::detect(&env("", "", true)),
            Some(NotifyKind::Osc99)
        );
        assert_eq!(
            TerminalNotify::detect(&env("Apple_Terminal", "", false)),
            None
        );
    }

    #[test]
    fn message_says_what_happened() {
        assert_eq!(
            TerminalNotify::message("Fix\nthe parser", true),
            "Connor: Fix the parser needs your approval"
        );
        assert_eq!(
            TerminalNotify::message("", false),
            "Connor: a thread finished"
        );
    }
}
