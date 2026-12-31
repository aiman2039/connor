//! The short view of the agent's steps: what it only looked at or ran between two replies is
//! one line, "Looked at 14 things, ran 2 commands, 1 failed".

use ratatui::text::{Line, Span};
use serde_json::Value;

use super::lines::LineHelpers;
use super::palette::{BAD, DIM};
use super::steps::Steps;
use crate::tui::transcript::{ToolEntry, ToolStatus};

/// Commands that only read.
const LOOKS: [&str; 19] = [
    "rg", "grep", "ls", "cat", "head", "tail", "wc", "fd", "tree", "pwd", "which", "nl", "stat",
    "file", "du", "jq", "sort", "echo", "true",
];
const GIT_LOOKS: [&str; 7] = [
    "status",
    "diff",
    "log",
    "show",
    "blame",
    "fetch",
    "rev-parse",
];
const KEY: &str = "Ctrl+O";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Look,
    Command,
    Other,
}

pub struct Fold;

impl Fold {
    /// The step can go into the one line: it changed no file and asked the user nothing. One
    /// that waits for the user always shows.
    pub fn takes(tool: &ToolEntry) -> bool {
        tool.status != ToolStatus::Waiting
            && !matches!(
                tool.name.as_str(),
                "write_file"
                    | "edit_file"
                    | "Write"
                    | "Edit"
                    | "ask_user"
                    | "delegate"
                    | "spawn_thread"
                    | "request_change"
            )
    }

    /// The steps as one line. A step that runs is on the line above the message; it counts
    /// here when it ends.
    pub fn line(tools: &[&ToolEntry], width: usize) -> Option<Line<'static>> {
        let ended: Vec<&ToolEntry> = tools
            .iter()
            .copied()
            .filter(|t| t.status != ToolStatus::Running)
            .collect();
        match ended[..] {
            [] => return None,
            [one] => return Some(Steps::line(one, width)),
            _ if ended.iter().all(|t| Steps::folds(t)) => return Some(Steps::reads(&ended, width)),
            _ => {}
        }
        let count = |kind| ended.iter().filter(|t| Self::kind(t) == kind).count();
        let part = |n: usize, verb: &str, what: &str| {
            (n > 0).then(|| format!("{verb} {n} {what}{}", if n == 1 { "" } else { "s" }))
        };
        let parts: Vec<String> = [
            part(count(Kind::Look), "looked at", "thing"),
            part(count(Kind::Command), "ran", "command"),
            part(count(Kind::Other), "used", "other tool"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut text = parts.join(", ");
        if let Some(first) = text.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let failed = ended
            .iter()
            .filter(|t| t.status == ToolStatus::Failed || Steps::exit_code(t).is_some())
            .count();
        let bad = if failed == 0 {
            String::new()
        } else {
            format!(", {failed} failed")
        };
        let room = width.saturating_sub(bad.chars().count() + 2);
        let text = LineHelpers::cut(&text, room);
        let used = LineHelpers::cells(&text) + bad.chars().count() + 2;
        let mut spans = vec![
            Span::styled(format!(" {text}"), DIM),
            Span::styled(bad, BAD),
        ];
        let gap = width.saturating_sub(used + KEY.len());
        if gap > 1 {
            spans.push(Span::styled(format!("{:gap$}{KEY}", ""), DIM));
        }
        Some(Line::from(spans))
    }

    fn kind(tool: &ToolEntry) -> Kind {
        match tool.name.as_str() {
            "read_file" | "Read" | "list_dir" | "glob" | "Glob" | "grep" | "Grep"
            | "scip_query" | "load_rules" | "command_output" => Kind::Look,
            "run_command" | "Bash" => {
                let input: Value = serde_json::from_str(&tool.input).unwrap_or(Value::Null);
                let looks = match (&input["argv"], input["command"].as_str()) {
                    (Value::Array(argv), _) => {
                        let words: Vec<String> = argv
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect();
                        Self::looks(&words)
                    }
                    (_, Some(line)) => Self::commands(line)
                        .is_some_and(|all| all.iter().all(|words| Self::looks(words))),
                    _ => false,
                };
                if looks { Kind::Look } else { Kind::Command }
            }
            _ => Kind::Other,
        }
    }

    fn looks(words: &[String]) -> bool {
        let has = |flag: &str| words.iter().any(|w| w == flag);
        match words.first().map(String::as_str) {
            Some("cd") => true,
            Some("git") => words
                .iter()
                .skip(1)
                .find(|w| !w.starts_with('-'))
                .is_some_and(|w| GIT_LOOKS.contains(&w.as_str())),
            Some("sed") => has("-n") && !words.iter().any(|w| w.starts_with("-i")),
            Some("find") => !["-delete", "-exec", "-execdir", "-ok"].into_iter().any(has),
            Some(program) => LOOKS.contains(&program),
            None => true,
        }
    }

    /// The commands of a shell line, as words. `None` when it writes a file or is more than
    /// a list of commands: then it counts as a command that ran.
    fn commands(line: &str) -> Option<Vec<Vec<String>>> {
        let line = ["2>/dev/null", "2>&1", ">/dev/null"]
            .iter()
            .fold(line.to_string(), |line, none| line.replace(none, " "));
        let mut all = vec![Vec::new()];
        let mut word = String::new();
        let mut quote = None;
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match (quote, c) {
                (Some(q), _) if c == q => quote = None,
                (Some('\''), _) => word.push(c),
                (_, '\\') => word.extend(chars.next()),
                (Some(_), '`' | '$') if c == '`' || chars.as_str().starts_with('(') => return None,
                (Some(_), _) => word.push(c),
                (None, '\'' | '"') => quote = Some(c),
                (None, '>' | '`' | '(' | '{') => return None,
                (None, ';' | '|' | '&' | '\n') => {
                    all.last_mut()?.extend(Self::word(&mut word));
                    all.push(Vec::new());
                }
                (None, _) if c.is_whitespace() => all.last_mut()?.extend(Self::word(&mut word)),
                (None, _) => word.push(c),
            }
        }
        all.last_mut()?.extend(Self::word(&mut word));
        Some(all)
    }

    fn word(word: &mut String) -> Option<String> {
        (!word.is_empty()).then(|| std::mem::take(word))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash(line: &str, status: ToolStatus) -> ToolEntry {
        ToolEntry {
            id: "1".into(),
            name: "Bash".into(),
            input: serde_json::json!({ "command": line }).to_string(),
            status,
            result: None,
        }
    }

    #[test]
    fn a_command_that_only_reads_is_a_look() {
        for line in [
            "rg -n \"a|b > c\" src",
            "cd x && sed -n 1,5p a.rs; git -C diff log | head -3",
            "grep -rn 'x' . 2>/dev/null || true",
            "find . -name '*.rs'",
        ] {
            assert_eq!(
                Fold::kind(&bash(line, ToolStatus::Ok)),
                Kind::Look,
                "{line}"
            );
        }
        for line in [
            "cargo test",
            "sed -i '' s/a/b/ x",
            "cat a > b",
            "find . -delete",
            "ls && rm x",
            "echo \"$(rm x)\"",
            "git push",
        ] {
            assert_eq!(
                Fold::kind(&bash(line, ToolStatus::Ok)),
                Kind::Command,
                "{line}"
            );
        }
    }

    #[test]
    fn many_steps_are_one_line_with_what_failed() {
        use ToolStatus::{Failed, Ok, Running};
        let all = [
            bash("rg a", Ok),
            bash("rg b", Failed),
            bash("cargo test", Ok),
            bash("rg c", Running),
        ];
        let line = |n: usize, width| {
            let line = Fold::line(&all[..n].iter().collect::<Vec<_>>(), width);
            line.map(|l| l.to_string())
        };
        assert_eq!(line(1, 60).as_deref(), Some(" Ran rg a"));
        let two = line(2, 40).unwrap();
        assert!(two.starts_with(" Looked at 2 things, 1 failed ") && two.ends_with("Ctrl+O"));
        assert!(two.chars().count() < 40, "{two:?}");
        assert_eq!(
            line(4, 45).as_deref(),
            Some(" Looked at 2 things, ran 1 command, 1 failed")
        );
        assert_eq!(Fold::line(&[&all[3]], 40), None);
    }
}
