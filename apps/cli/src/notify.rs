//! Terminal notifications when a thread needs the user or finishes: OSC 9 (iTerm2,
//! WezTerm, Ghostty, foot) or OSC 99 (kitty), with tmux passthrough; any other terminal
//! gets the bell. Text is sanitized: a thread goal can come from the model and must not
//! carry control sequences to the terminal. `CONNOR_NOTIFY` turns kinds on and off
//! (`off`, `blocked`, `done`; see `NotifySettings`).

use std::io::{IsTerminal, Write, stdout};

use connor_backend::agent::ThreadRunStatus;
use connor_backend::config::NotifySettings;

/// Characters of a notification text.
const MAX_TEXT: usize = 160;

/// The escape sequence a terminal understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NotifyKind {
    Osc9,
    Osc99,
    /// A terminal with no notification sequence: the bell (BEL).
    Bell,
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
    /// Tells the user that a run needs them (`paused`) or finished.
    pub fn run_ended(goal: &str, paused: bool) {
        let status = if paused {
            ThreadRunStatus::Blocked
        } else {
            ThreadRunStatus::Done
        };
        Self::thread_changed(goal, status);
    }

    /// Tells the user that a thread is now blocked, done or failed. No output for other
    /// states, a kind that is off, or a stdout that is not a terminal.
    pub fn thread_changed(label: &str, status: ThreadRunStatus) {
        let Some(what) = Self::what(status, NotifySettings::from_env()) else {
            return;
        };
        if !stdout().is_terminal() {
            return;
        }
        let kind = Self::detect(&Self::env()).unwrap_or(NotifyKind::Bell);
        let text = Self::message(label, what);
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

    /// What the text says for `status`; `None` when no notification goes out.
    fn what(status: ThreadRunStatus, settings: NotifySettings) -> Option<&'static str> {
        match status {
            ThreadRunStatus::Blocked if settings.blocked => Some("needs your approval"),
            ThreadRunStatus::Done if settings.done => Some("finished"),
            ThreadRunStatus::Error if settings.done => Some("failed"),
            _ => None,
        }
    }

    fn message(goal: &str, what: &str) -> String {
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
            // tmux handles the bell itself; it needs no passthrough.
            NotifyKind::Bell => return "\x07".to_string(),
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
    fn each_kind_can_be_turned_off() {
        let all = NotifySettings::parse(None, None);
        assert_eq!(
            TerminalNotify::what(ThreadRunStatus::Error, all),
            Some("failed")
        );
        assert_eq!(TerminalNotify::what(ThreadRunStatus::Working, all), None);
        let blocked = NotifySettings::parse(Some("blocked"), None);
        assert_eq!(TerminalNotify::what(ThreadRunStatus::Done, blocked), None);
        assert!(TerminalNotify::what(ThreadRunStatus::Blocked, blocked).is_some());
        let off = NotifySettings::parse(Some("off"), None);
        assert_eq!(TerminalNotify::what(ThreadRunStatus::Blocked, off), None);
    }

    #[test]
    fn other_terminals_get_the_bell() {
        assert_eq!(
            TerminalNotify::sequence(NotifyKind::Bell, "hi", true),
            "\x07"
        );
    }

    #[test]
    fn message_says_what_happened() {
        assert_eq!(
            TerminalNotify::message("Fix\nthe parser", "needs your approval"),
            "Connor: Fix the parser needs your approval"
        );
        assert_eq!(
            TerminalNotify::message("", "finished"),
            "Connor: a thread finished"
        );
    }
}
