//! Tool calls as sentences: "Read worker.rs and policy.rs", "Edited src/x.rs  +2 −1".

use std::time::Duration;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use serde_json::Value;

use super::lines::LineHelpers;
use super::palette::{ACCENT, BAD, DIM, GOOD, WAITS};
use crate::tui::transcript::{ToolEntry, ToolStatus};

/// Files a folded line of reads names; the rest are counted.
const NAMED_READS: usize = 3;
/// Output lines shown under a command the user ran with `!`.
const USER_OUTPUT_ROWS: usize = 12;

/// What the open thread's run does now, for the line above the message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub text: String,
    /// How long it does this.
    pub action: Duration,
    /// How long the run goes.
    pub run: Duration,
    /// The agent ended its turn and only background work goes on: a message goes to it now.
    pub waits: bool,
}

/// How a tool is named in each state: "Reading", "Read", "read".
struct Verb {
    now: &'static str,
    done: &'static str,
    plain: &'static str,
}

const fn verb(now: &'static str, done: &'static str, plain: &'static str) -> Verb {
    Verb { now, done, plain }
}

pub struct Steps;

impl Steps {
    /// The to-do list has its own line above the message, so its calls are not steps.
    pub fn hidden(tool: &ToolEntry) -> bool {
        tool.name == "todo" && tool.status != ToolStatus::Failed
    }

    /// A finished read: reads in a row fold into one line.
    pub fn folds(tool: &ToolEntry) -> bool {
        matches!(tool.name.as_str(), "read_file" | "Read") && tool.status == ToolStatus::Ok
    }

    /// "Read worker.rs, policy.rs and 4 more".
    pub fn reads(tools: &[&ToolEntry], width: usize) -> Line<'static> {
        if let [one] = tools {
            return Self::line(one, width);
        }
        let mut names: Vec<String> = Vec::new();
        for tool in tools {
            let path = Self::subject(tool);
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let text = match names.len() {
            n if n > NAMED_READS => {
                format!(
                    "{} and {} more",
                    names[..NAMED_READS].join(", "),
                    n - NAMED_READS
                )
            }
            n if n > 1 => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
            _ => names.join(""),
        };
        Self::styled("Read", &text, width, DIM)
    }

    /// One call as one line.
    pub fn line(tool: &ToolEntry, width: usize) -> Line<'static> {
        let (verb, subject) = (Self::verb(tool), Self::subject(tool));
        match tool.status {
            ToolStatus::Running => Self::styled(verb.now, &subject, width, ACCENT),
            ToolStatus::Waiting => {
                Self::styled(&format!("Wants to {}", verb.plain), &subject, width, WAITS)
            }
            ToolStatus::Failed => {
                let why = tool
                    .result
                    .as_deref()
                    .and_then(|r| {
                        // The fence of a code block says nothing.
                        let says = |l: &&str| !l.trim().is_empty() && !l.trim().starts_with("```");
                        r.lines().find(says)
                    })
                    .unwrap_or_default();
                let text = if why.is_empty() {
                    subject
                } else {
                    format!("{subject}: {why}")
                };
                Self::styled(&format!("Could not {}", verb.plain), &text, width, BAD)
            }
            ToolStatus::Ok => {
                if tool.name == "ask_user" {
                    let answer = tool.result.as_deref().unwrap_or_default();
                    let answer = answer.strip_prefix("The user chose: ").map(|a| {
                        a.split(". Their note:")
                            .next()
                            .unwrap_or(a)
                            .trim_end_matches('.')
                    });
                    return match answer {
                        Some(answer) => Self::styled("You chose", answer, width, DIM),
                        None => Self::styled("You let Connor decide:", &subject, width, DIM),
                    };
                }
                let tail = Self::tail(tool);
                let room = tail
                    .iter()
                    .map(|s| s.content.chars().count())
                    .sum::<usize>();
                let mut line = Self::styled(
                    verb.done,
                    &subject,
                    width.saturating_sub(room),
                    Self::done(tool),
                );
                line.spans.extend(tail);
                line
            }
        }
    }

    /// A call that runs now, as text: "Editing src/x.rs". `None` for the to-do list.
    pub fn now(name: &str, input: &Value) -> Option<String> {
        let call = ToolEntry {
            id: String::new(),
            name: name.to_string(),
            input: input.to_string(),
            status: ToolStatus::Running,
            result: None,
        };
        let text = format!("{} {}", Self::verb(&call).now, Self::subject(&call));
        (!Self::hidden(&call)).then(|| text.trim_end().to_string())
    }

    /// The call's output: all of it (`Ctrl+O`), or the last rows for the user's own command.
    pub fn output(tool: &ToolEntry, width: usize, all: bool) -> Vec<Line<'static>> {
        let Some(result) = tool.result.as_deref() else {
            return Vec::new();
        };
        let mut lines: Vec<Line<'static>> =
            LineHelpers::wrap(result.trim_end(), width.saturating_sub(4))
                .into_iter()
                .map(|l| Line::styled(format!("   {l}"), DIM))
                .collect();
        if !all && lines.len() > USER_OUTPUT_ROWS {
            let hidden = lines.len() - USER_OUTPUT_ROWS;
            lines.drain(..hidden);
            lines.insert(
                0,
                Line::styled(
                    format!("   … {hidden} earlier lines, Ctrl+O shows them"),
                    DIM,
                ),
            );
        }
        lines
    }

    /// `verb` in the color of how the call goes, then what it is about.
    fn styled(verb: &str, subject: &str, width: usize, style: Style) -> Line<'static> {
        let room = width.saturating_sub(verb.chars().count() + 3);
        Line::from(vec![
            Span::styled(format!(" {verb} "), style),
            Span::raw(LineHelpers::cut(subject, room)),
        ])
    }

    /// Green for an edit or a command that worked; a call that only looked stays dim.
    fn done(tool: &ToolEntry) -> Style {
        match tool.name.as_str() {
            "write_file" | "edit_file" | "Write" | "Edit" | "Bash" => GOOD,
            "run_command" if Self::exit_code(tool).is_some() => BAD,
            "run_command" => GOOD,
            _ => DIM,
        }
    }

    /// The exit code of a command that failed.
    pub fn exit_code(tool: &ToolEntry) -> Option<&str> {
        let result = tool.result.as_deref()?;
        let code = result.lines().find_map(|l| l.strip_prefix("exit "));
        code.filter(|code| *code != "0")
    }

    /// `+2 −1` after an edit, the exit code after a command that failed.
    fn tail(tool: &ToolEntry) -> Vec<Span<'static>> {
        let result = tool.result.as_deref().unwrap_or_default();
        match tool.name.as_str() {
            "write_file" | "edit_file" => {
                let Some((added, removed)) = Self::counts(result) else {
                    return Vec::new();
                };
                let mut spans = vec![Span::raw("  ")];
                spans.extend(LineHelpers::counts(added, removed));
                spans
            }
            "run_command" => Self::exit_code(tool)
                .map(|code| Span::styled(format!("  exit {code}"), BAD))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }

    /// `wrote x (+2 -1, 40 bytes)` → `(2, 1)`.
    fn counts(result: &str) -> Option<(usize, usize)> {
        let (_, rest) = result.lines().next()?.rsplit_once("(+")?;
        let (added, rest) = rest.split_once(" -")?;
        let removed: String = rest.chars().take_while(char::is_ascii_digit).collect();
        Some((added.parse().ok()?, removed.parse().ok()?))
    }

    fn verb(tool: &ToolEntry) -> Verb {
        match tool.name.as_str() {
            "read_file" | "Read" => verb("Reading", "Read", "read"),
            "list_dir" => verb("Listing", "Listed", "list"),
            "glob" | "Glob" => verb("Looking for files", "Looked for files", "look for files"),
            "grep" | "Grep" => verb("Searching for", "Searched for", "search for"),
            "write_file" | "edit_file" | "Write" | "Edit" => verb("Editing", "Edited", "edit"),
            "run_command" | "Bash" => verb("Running", "Ran", "run"),
            "scip_query" => verb("Looking up", "Looked up", "look up"),
            "connor_check" => verb("Checking the rules", "Checked the rules", "check the rules"),
            "load_rules" => verb(
                "Reading the rules for",
                "Read the rules for",
                "read the rules for",
            ),
            "request_change" => verb(
                "Asking for a change in",
                "Asked for a change in",
                "ask for a change in",
            ),
            "propose_plan" => verb("Writing a plan", "Wrote a plan", "write a plan"),
            "ask_user" => verb("Asking", "Asked", "ask"),
            "delegate" => verb("Handing work to", "Handed work to", "hand work to"),
            "spawn_thread" => verb(
                "Starting a thread in",
                "Started a thread in",
                "start a thread in",
            ),
            "wait_threads" => verb(
                "Waiting for its threads",
                "Waited for its threads",
                "wait for its threads",
            ),
            "todo" => verb(
                "Updating the steps",
                "Updated the steps",
                "update the steps",
            ),
            _ => verb("Using", "Used", "use"),
        }
    }

    /// What the call is about: its path, command, pattern or component; the tool's name for
    /// a tool without a sentence of its own.
    fn subject(tool: &ToolEntry) -> String {
        let input: Value = serde_json::from_str(&tool.input).unwrap_or(Value::Null);
        let about = Self::about(&input);
        if input.get("argv").is_some_and(Value::is_array) {
            return about.unwrap_or_default();
        }
        let known = Self::verb(tool).plain != "use";
        match (known, about) {
            (true, Some(about)) => about,
            (true, None) => String::new(),
            (false, Some(about)) => format!("{}  {about}", tool.name),
            (false, None) => tool.name.clone(),
        }
    }

    /// The path, command, pattern or component in a call's input.
    pub fn about(input: &Value) -> Option<String> {
        if let Some(argv) = input.get("argv").and_then(Value::as_array) {
            let words: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
            return Some(words.join(" "));
        }
        [
            "path",
            "file_path",
            "command",
            "pattern",
            "component",
            "question",
            "symbol",
            "query",
        ]
        .iter()
        .find_map(|k| input.get(k).and_then(Value::as_str))
        .map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, input: &str, status: ToolStatus, result: &str) -> ToolEntry {
        ToolEntry {
            id: "1".into(),
            name: name.into(),
            input: input.into(),
            status,
            result: (!result.is_empty()).then(|| result.into()),
        }
    }

    fn text(tool: &ToolEntry) -> String {
        Steps::line(tool, 80).to_string()
    }

    #[test]
    fn calls_read_as_sentences() {
        use ToolStatus::{Failed, Ok, Running, Waiting};
        let edit = r#"{"path":"src/x.rs","content":"a"}"#;
        for (entry, want) in [
            (
                tool("write_file", edit, Ok, "wrote src/x.rs (+2 -1, 9 bytes)"),
                " Edited src/x.rs  +2 −1",
            ),
            (
                tool("write_file", edit, Waiting, ""),
                " Wants to edit src/x.rs",
            ),
            (tool("write_file", edit, Running, ""), " Editing src/x.rs"),
            (
                tool("write_file", edit, Failed, "outside the repo\nmore"),
                " Could not edit src/x.rs: outside the repo",
            ),
            (
                tool(
                    "Bash",
                    r#"{"command":"make"}"#,
                    Failed,
                    "```\nExit code 2\n```",
                ),
                " Could not run make: Exit code 2",
            ),
            (
                tool(
                    "run_command",
                    r#"{"argv":["cargo","test"]}"#,
                    Ok,
                    "exit 101\nboom",
                ),
                " Ran cargo test  exit 101",
            ),
            (
                tool(
                    "ask_user",
                    r#"{"question":"For whom?"}"#,
                    Ok,
                    "The user chose: Just me.",
                ),
                " You chose Just me",
            ),
            (
                tool("mcp__db__query", r#"{"query":"select 1"}"#, Ok, "1"),
                " Used mcp__db__query  select 1",
            ),
        ] {
            assert_eq!(text(&entry), want);
        }
        assert!(Steps::hidden(&tool("todo", "{}", Ok, "")));
        assert!(!Steps::hidden(&tool("todo", "{}", Failed, "bad")));
    }

    #[test]
    fn reads_in_a_row_name_three_files_and_count_the_rest() {
        let read = |path: &str| {
            tool(
                "read_file",
                &format!(r#"{{"path":"{path}"}}"#),
                ToolStatus::Ok,
                "x",
            )
        };
        let all: Vec<ToolEntry> = ["a/1.rs", "a/2.rs", "b/3.rs", "4.rs", "5.rs"]
            .map(read)
            .into();
        let line = |n: usize| Steps::reads(&all[..n].iter().collect::<Vec<_>>(), 80).to_string();
        assert_eq!(line(1), " Read a/1.rs");
        assert_eq!(line(2), " Read 1.rs and 2.rs");
        assert_eq!(line(3), " Read 1.rs, 2.rs and 3.rs");
        assert_eq!(line(5), " Read 1.rs, 2.rs, 3.rs and 2 more");
    }

    #[test]
    fn the_users_own_command_shows_its_last_rows() {
        let long = (1..=20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let run = tool("run_command", r#"{"argv":["x"]}"#, ToolStatus::Ok, &long);
        let short = Steps::output(&run, 80, false);
        assert_eq!(short.len(), USER_OUTPUT_ROWS + 1);
        assert!(short[0].to_string().contains("8 earlier lines"));
        assert_eq!(Steps::output(&run, 80, true).len(), 20);
    }
}
