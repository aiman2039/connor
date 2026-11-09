//! Per-component check commands (`.connor.jsonc` `checks`), run when an agent turn that
//! wrote into the component ends. A failure becomes a `[check]` note for the model;
//! it never blocks the turn.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;

use super::thread::AgentThread;
use crate::llm::{ContentBlock, Role};
use crate::scope::{ComponentCheck, META_FILE, RepoTrust, ScopeHelpers};

const DEFAULT_TIMEOUT_SECS: u64 = 300;
/// Output kept per failed check, from the end (where test runners print the summary).
const MAX_OUTPUT_BYTES: usize = 4_000;
/// Tools whose `path` input names a file the turn changed.
const WRITE_TOOLS: [&str; 2] = ["write_file", "edit_file"];
/// Prefixes of notes Connor adds to user turns; they do not start a new turn.
pub(super) const NOTE_PREFIXES: [&str; 3] = ["[hook]", "[check]", "[context]"];

/// Result of one check command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct CheckRun {
    pub component: String,
    pub command: String,
    pub ok: bool,
    /// Tail of stdout + stderr; empty when the check passed.
    pub output: String,
}

pub struct ChecksHelpers;

impl ChecksHelpers {
    /// Files written successfully since the user's last prompt (repo-relative).
    pub fn touched(thread: &AgentThread) -> Vec<String> {
        let start = thread
            .messages
            .iter()
            .rposition(|m| {
                m.role == Role::User
                    && m.content.iter().any(|b| match b {
                        ContentBlock::Text { text } => {
                            !NOTE_PREFIXES.iter().any(|p| text.starts_with(p))
                        }
                        _ => false,
                    })
            })
            .unwrap_or(0);
        let turn = &thread.messages[start..];
        let failed: Vec<&str> = turn
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    is_error: true,
                    ..
                } => Some(tool_use_id.as_str()),
                _ => None,
            })
            .collect();
        let mut paths: Vec<String> = turn
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                ContentBlock::ToolUse { id, name, input }
                    if WRITE_TOOLS.contains(&name.as_str()) && !failed.contains(&id.as_str()) =>
                {
                    input
                        .get("path")
                        .and_then(|p| p.as_str())
                        .map(str::to_string)
                }
                _ => None,
            })
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// The checks of each component (deepest `.connor.jsonc` folder) that owns a path.
    /// Components without checks are left out.
    pub fn for_paths(
        workspace_root: &Path,
        paths: &[String],
    ) -> (BTreeMap<String, Vec<ComponentCheck>>, Vec<String>) {
        let mut out = BTreeMap::new();
        let mut warnings = Vec::new();
        if !RepoTrust::is_trusted(workspace_root) {
            warnings.push(format!(
                "checks not run: {}",
                RepoTrust::refusal(workspace_root)
            ));
            return (out, warnings);
        }
        for path in paths {
            let path = path.trim_start_matches("./").trim_end_matches('/');
            let dir = Path::new(path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let dir = if dir.is_empty() { ".".to_string() } else { dir };
            let owner = ScopeHelpers::folder_chain(&dir)
                .into_iter()
                .rev()
                .find(|f| workspace_root.join(f).join(META_FILE).is_file());
            let Some(owner) = owner else { continue };
            if out.contains_key(&owner) {
                continue;
            }
            match ScopeHelpers::read_connor_meta(workspace_root, &owner) {
                Ok(Some(meta)) if !meta.checks.is_empty() => {
                    out.insert(owner, meta.checks);
                }
                Ok(_) => {}
                Err(err) => {
                    warnings.push(format!("checks in `{owner}/{META_FILE}` ignored: {err}"));
                }
            }
        }
        (out, warnings)
    }

    /// Runs one check from the repo root without a shell.
    pub async fn run(workspace_root: &Path, component: &str, check: &ComponentCheck) -> CheckRun {
        let command = check.command.join(" ");
        let fail = |output: String| CheckRun {
            component: component.to_string(),
            command: command.clone(),
            ok: false,
            output,
        };
        let Some((program, args)) = check.command.split_first() else {
            return fail("empty command".to_string());
        };
        let child = tokio::process::Command::new(program)
            .args(args)
            .current_dir(workspace_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let child = match child {
            Ok(child) => child,
            Err(err) => return fail(format!("could not start: {err}")),
        };
        let secs = check.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
        let output =
            match tokio::time::timeout(Duration::from_secs(secs), child.wait_with_output()).await {
                Ok(Ok(output)) => output,
                Ok(Err(err)) => return fail(format!("failed: {err}")),
                Err(_) => return fail(format!("timed out after {secs}s")),
            };
        if output.status.success() {
            return CheckRun {
                component: component.to_string(),
                command,
                ok: true,
                output: String::new(),
            };
        }
        let mut text = String::from_utf8_lossy(&output.stdout).to_string();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        fail(format!("{}\n{}", output.status, Self::tail(text.trim())))
    }

    /// The `[check]` note the model sees for failed runs.
    pub fn note(failed: &[&CheckRun]) -> String {
        let mut note = String::from(
            "[check] Component checks failed after your last turn. Fix them if they are caused by your changes:",
        );
        for run in failed {
            note.push_str(&format!(
                "\n\n`{}` in `{}`:\n{}",
                run.command, run.component, run.output
            ));
        }
        note
    }

    fn tail(text: &str) -> String {
        if text.len() <= MAX_OUTPUT_BYTES {
            return text.to_string();
        }
        let mut cut = text.len() - MAX_OUTPUT_BYTES;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        format!("…{}", &text[cut..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Message, Role};
    use serde_json::json;

    fn msg(role: Role, content: Vec<ContentBlock>) -> Message {
        Message {
            role,
            content,
            raw: None,
        }
    }

    #[test]
    fn touched_skips_failed_writes_and_earlier_turns() {
        let mut thread = AgentThread::new("t".into(), ".".into(), String::new());
        let write = |id: &str, path: &str| ContentBlock::ToolUse {
            id: id.into(),
            name: "write_file".into(),
            input: json!({ "path": path, "content": "x" }),
        };
        let result = |id: &str, is_error| ContentBlock::ToolResult {
            tool_use_id: id.into(),
            content: String::new(),
            is_error,
        };
        let text = |t: &str| ContentBlock::Text { text: t.into() };
        thread.messages = vec![
            msg(Role::User, vec![text("first")]),
            msg(Role::Assistant, vec![write("0", "old.rs")]),
            msg(Role::User, vec![result("0", false)]),
            msg(
                Role::User,
                vec![text("[check] earlier note"), text("second")],
            ),
            msg(
                Role::Assistant,
                vec![write("1", "a/x.rs"), write("2", "b/y.rs")],
            ),
            msg(Role::User, vec![result("1", false), result("2", true)]),
            msg(Role::User, vec![text("[hook] keep going")]),
            msg(Role::Assistant, vec![write("3", "a/x.rs")]),
            msg(Role::User, vec![result("3", false)]),
        ];
        assert_eq!(ChecksHelpers::touched(&thread), vec!["a/x.rs".to_string()]);
    }

    #[tokio::test]
    async fn run_reports_failure_output() {
        let root = std::env::temp_dir();
        let ok = ComponentCheck {
            command: vec!["true".into()],
            timeout_secs: None,
        };
        assert!(ChecksHelpers::run(&root, "a", &ok).await.ok);
        let bad = ComponentCheck {
            command: vec!["sh".into(), "-c".into(), "echo boom >&2; exit 3".into()],
            timeout_secs: None,
        };
        let run = ChecksHelpers::run(&root, "a", &bad).await;
        assert!(!run.ok);
        assert!(run.output.contains("boom"), "{}", run.output);
        let slow = ComponentCheck {
            command: vec!["sleep".into(), "5".into()],
            timeout_secs: Some(1),
        };
        assert!(
            ChecksHelpers::run(&root, "a", &slow)
                .await
                .output
                .contains("timed out")
        );
        let note = ChecksHelpers::note(&[&run]);
        assert!(
            note.starts_with("[check]") && note.contains("`sh -c echo boom >&2; exit 3` in `a`")
        );
    }
}
