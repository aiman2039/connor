//! Executable hooks configured in `.connor.jsonc` `hooks`.
//!
//! Protocol: the hook's argv runs from the repo root (no shell) with the event as JSON on
//! stdin. Exit 0 = continue; stdout may be a JSON object `{"decision":"block","reason":…}`
//! or `{"context":…}`, or plain text used as context. Exit 2 = block, stderr is the reason.
//! Any other exit, a timeout, or a spawn error is reported and never blocks (fail-open).
//!
//! The last result of each hook (by event, command and tools filter) is kept in memory for
//! `/hooks`; it covers the runs of this process only.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::process::{ProcessError, ProcessHelpers, ProcessRequest};
use crate::scope::{HookEntry, HookEvent, META_FILE, RepoTrust, ScopeHelpers};

const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TEXT_BYTES: usize = 10_000;
/// Output read from a hook per stream. Larger than the text kept: stdout must stay valid JSON.
const MAX_HOOK_OUTPUT_BYTES: usize = 1_000_000;
/// Characters of a hook's reason or context kept for `/hooks`.
const LAST_TEXT_CHARS: usize = 200;

/// A hook's identity for its last result: event, argv and tools filter.
type HookKey = (&'static str, Vec<String>, Vec<String>);

/// The last result of each hook run in this process.
static LAST_RUNS: LazyLock<Mutex<HashMap<HookKey, HookRun>>> = LazyLock::new(Default::default);

/// How a hook run ended, for `/hooks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookResult {
    /// It blocked the prompt, the tool call or the turn end.
    Blocked,
    /// It continued and added context.
    Context,
    /// It could not decide (crash, timeout, missing program); the loop continued.
    Failed,
    /// It continued without context.
    Ok,
}

/// The last run of one hook in this process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookRun {
    pub result: HookResult,
    pub at_ms: u64,
    /// The first line of the reason or context, cut to 200 characters; empty for `ok`.
    pub text: String,
}

/// One configured hook of a thread and its last result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookView {
    /// The folder whose `.connor.jsonc` lists it (`.` = the repo root).
    pub folder: String,
    pub event: HookEvent,
    pub command: Vec<String>,
    /// Only these tools (`pre_tool` / `post_tool`); empty = all.
    pub tools: Vec<String>,
    pub timeout_secs: u64,
    /// `None` = it has not run in this process.
    pub last: Option<HookRun>,
}

/// What a hook decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookOutcome {
    Continue {
        context: Option<String>,
    },
    Block {
        reason: String,
    },
    /// The hook could not decide (crash, timeout, missing program). The loop continues.
    Failed {
        reason: String,
    },
}

pub struct HookHelpers;

impl HookHelpers {
    /// Hooks from every `.connor.jsonc` on the path root → `scope`, in that order. A `.connor.jsonc`
    /// that fails to parse contributes no hooks and a warning (`connor check` reports it).
    pub fn collect(workspace_root: &Path, scope: &str) -> (Vec<HookEntry>, Vec<String>) {
        let (sourced, warnings) = Self::collect_sourced(workspace_root, scope);
        (
            sourced.into_iter().map(|(_, hook)| hook).collect(),
            warnings,
        )
    }

    /// The hooks of [`Self::collect`] with their folder and their last result in this
    /// process (`/hooks`).
    pub fn list(workspace_root: &Path, scope: &str) -> (Vec<HookView>, Vec<String>) {
        let (sourced, warnings) = Self::collect_sourced(workspace_root, scope);
        let last = LAST_RUNS.lock().unwrap_or_else(PoisonError::into_inner);
        let views = sourced
            .into_iter()
            .map(|(folder, hook)| {
                let run = last.get(&Self::key(&hook)).cloned();
                let HookEntry {
                    event,
                    command,
                    tools,
                    timeout_secs,
                } = hook;
                HookView {
                    folder,
                    event,
                    command,
                    tools,
                    timeout_secs: timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS),
                    last: run,
                }
            })
            .collect();
        (views, warnings)
    }

    fn collect_sourced(
        workspace_root: &Path,
        scope: &str,
    ) -> (Vec<(String, HookEntry)>, Vec<String>) {
        let mut hooks = Vec::new();
        let mut warnings = Vec::new();
        if !RepoTrust::is_trusted(workspace_root) {
            warnings.push(format!(
                "hooks not run: {}",
                RepoTrust::refusal(workspace_root)
            ));
            return (hooks, warnings);
        }
        for folder in ScopeHelpers::folder_chain(scope) {
            match ScopeHelpers::read_connor_meta(workspace_root, &folder) {
                Ok(Some(meta)) => {
                    hooks.extend(meta.hooks.into_iter().map(|h| (folder.clone(), h)));
                }
                Ok(None) => {}
                Err(err) => {
                    warnings.push(format!("hooks in `{folder}/{META_FILE}` ignored: {err}"));
                }
            }
        }
        (hooks, warnings)
    }

    /// Runs one hook and keeps its result for `/hooks`. `payload` is a JSON object;
    /// `"event"` is added to it.
    pub async fn run(workspace_root: &Path, hook: &HookEntry, payload: &Value) -> HookOutcome {
        let outcome = Self::run_once(workspace_root, hook, payload).await;
        Self::remember(hook, &outcome);
        outcome
    }

    fn key(hook: &HookEntry) -> HookKey {
        (
            hook.event.as_str(),
            hook.command.clone(),
            hook.tools.clone(),
        )
    }

    fn remember(hook: &HookEntry, outcome: &HookOutcome) {
        let (result, text) = match outcome {
            HookOutcome::Continue { context: None } => (HookResult::Ok, ""),
            HookOutcome::Continue {
                context: Some(context),
            } => (HookResult::Context, context.as_str()),
            HookOutcome::Block { reason } => (HookResult::Blocked, reason.as_str()),
            HookOutcome::Failed { reason } => (HookResult::Failed, reason.as_str()),
        };
        let run = HookRun {
            result,
            at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            text: Self::short(text),
        };
        LAST_RUNS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(Self::key(hook), run);
    }

    /// The first non-blank line, cut to [`LAST_TEXT_CHARS`]; `…` marks a cut.
    fn short(text: &str) -> String {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = lines.next().unwrap_or_default();
        let mut short: String = first.chars().take(LAST_TEXT_CHARS).collect();
        if first.chars().count() > LAST_TEXT_CHARS || lines.next().is_some() {
            short.push('…');
        }
        short
    }

    async fn run_once(workspace_root: &Path, hook: &HookEntry, payload: &Value) -> HookOutcome {
        if hook.command.is_empty() {
            return HookOutcome::Failed {
                reason: "hook has an empty command".to_string(),
            };
        }
        let label = hook.command.join(" ");
        let mut input = payload.clone();
        if let Some(map) = input.as_object_mut() {
            map.insert(
                "event".to_string(),
                serde_json::to_value(hook.event).unwrap_or(Value::Null),
            );
        }
        let timeout = Duration::from_secs(hook.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS));
        let run = ProcessHelpers::run(ProcessRequest {
            argv: &hook.command,
            cwd: workspace_root,
            stdin: Some(input.to_string().into_bytes()),
            timeout,
            max_stream_bytes: MAX_HOOK_OUTPUT_BYTES,
        });
        let output = match run.await {
            Ok(output) => output,
            Err(ProcessError::Spawn { source }) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` could not start: {source}"),
                };
            }
            Err(ProcessError::Wait { source }) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` failed: {source}"),
                };
            }
            Err(ProcessError::TimedOut) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` timed out after {}s", timeout.as_secs()),
                };
            }
        };
        let stdout = Self::cap(String::from_utf8_lossy(&output.stdout).trim());
        let stderr = Self::cap(String::from_utf8_lossy(&output.stderr).trim());
        match output.status.code() {
            Some(0) => Self::parse_stdout(&stdout),
            Some(2) => HookOutcome::Block {
                reason: if stderr.is_empty() {
                    format!("blocked by hook `{label}`")
                } else {
                    stderr
                },
            },
            code => HookOutcome::Failed {
                reason: format!(
                    "hook `{label}` exited {}: {stderr}",
                    code.map_or("by signal".to_string(), |c| c.to_string())
                ),
            },
        }
    }

    /// Hooks for `event`; for tool events, only those whose `tools` filter matches `tool`.
    pub fn matching<'a>(
        hooks: &'a [HookEntry],
        event: HookEvent,
        tool: Option<&str>,
    ) -> Vec<&'a HookEntry> {
        hooks
            .iter()
            .filter(|h| h.event == event)
            .filter(|h| h.tools.is_empty() || tool.is_some_and(|t| h.tools.iter().any(|x| x == t)))
            .collect()
    }

    fn parse_stdout(stdout: &str) -> HookOutcome {
        if stdout.is_empty() {
            return HookOutcome::Continue { context: None };
        }
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(stdout) else {
            return HookOutcome::Continue {
                context: Some(stdout.to_string()),
            };
        };
        let text = |key: &str| map.get(key).and_then(Value::as_str).map(str::to_string);
        if text("decision").as_deref() == Some("block") {
            return HookOutcome::Block {
                reason: text("reason").unwrap_or_else(|| "blocked by hook".to_string()),
            };
        }
        HookOutcome::Continue {
            context: text("context").filter(|c| !c.trim().is_empty()),
        }
    }

    fn cap(text: &str) -> String {
        if text.len() <= MAX_TEXT_BYTES {
            return text.to_string();
        }
        let cut = (0..=MAX_TEXT_BYTES)
            .rev()
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(0);
        format!("{}… [truncated]", &text[..cut])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::HookEvent;

    fn repo(files: &[(&str, &str)]) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-hooks-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    #[test]
    fn collects_root_to_scope_in_order() {
        let dir = repo(&[
            (
                ".connor.jsonc",
                r#"{ "title": "R", "oneLiner": "r", "hooks": [
                { "event": "turn_end", "command": ["root.sh"] } ] }"#,
            ),
            (
                "a/.connor.jsonc",
                r#"{ "title": "A", "oneLiner": "a", "hooks": [
                { "event": "pre_tool", "command": ["guard.sh", "--strict"], "tools": ["write_file"], "timeoutSecs": 5 } ] }"#,
            ),
            ("a/b/.connor.jsonc", r#"{ "title": "B", "oneLiner": "b" }"#),
            (
                "c/.connor.jsonc",
                r#"{ "title": "C", "oneLiner": "c", "hooks": [
                { "event": "post_tool", "command": ["other.sh"] } ] }"#,
            ),
        ]);
        let (hooks, warnings) = HookHelpers::collect(&dir, "a/b");
        assert!(warnings.is_empty());
        let summary: Vec<(HookEvent, &str)> = hooks
            .iter()
            .map(|h| (h.event, h.command[0].as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (HookEvent::TurnEnd, "root.sh"),
                (HookEvent::PreTool, "guard.sh")
            ]
        );
        assert_eq!(hooks[1].tools, ["write_file"]);
        assert_eq!(hooks[1].timeout_secs, Some(5));
    }

    #[test]
    fn broken_connor_is_a_warning_not_an_error() {
        let dir = repo(&[(
            ".connor.jsonc",
            r#"{ "hooks": [ { "event": "nope", "command": ["x"] } ] }"#,
        )]);
        let (hooks, warnings) = HookHelpers::collect(&dir, ".");
        assert!(hooks.is_empty());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].starts_with("hooks in `./.connor.jsonc` ignored"),
            "{warnings:?}"
        );
    }

    fn hook(
        event: HookEvent,
        script: &str,
        dir: &std::path::Path,
        timeout: Option<u64>,
    ) -> HookEntry {
        let path = dir.join(format!("hook-{}.sh", script.len()));
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&path, script).unwrap();
        HookEntry {
            event,
            command: vec!["sh".to_string(), path.display().to_string()],
            tools: vec![],
            timeout_secs: timeout,
        }
    }

    async fn outcome(script: &str, timeout: Option<u64>) -> HookOutcome {
        let dir = repo(&[]);
        let h = hook(HookEvent::PreTool, script, &dir, timeout);
        HookHelpers::run(
            &dir,
            &h,
            &serde_json::json!({ "tool": { "name": "write_file" } }),
        )
        .await
    }

    #[tokio::test]
    async fn exit_codes_and_stdout_map_to_outcomes() {
        assert_eq!(
            outcome("exit 0", None).await,
            HookOutcome::Continue { context: None }
        );
        assert_eq!(
            outcome(
                r#"echo '{"decision":"block","reason":"no writes on Friday"}'"#,
                None
            )
            .await,
            HookOutcome::Block {
                reason: "no writes on Friday".to_string()
            }
        );
        assert_eq!(
            outcome(r#"echo '{"context":"remember the style guide"}'"#, None).await,
            HookOutcome::Continue {
                context: Some("remember the style guide".to_string())
            }
        );
        assert_eq!(
            outcome("echo plain note", None).await,
            HookOutcome::Continue {
                context: Some("plain note".to_string())
            }
        );
        assert_eq!(
            outcome("echo 'tests failed' >&2; exit 2", None).await,
            HookOutcome::Block {
                reason: "tests failed".to_string()
            }
        );
        assert!(
            matches!(outcome("echo boom >&2; exit 1", None).await, HookOutcome::Failed { reason } if reason.contains("exited 1: boom"))
        );
        assert!(
            matches!(outcome("sleep 5", Some(1)).await, HookOutcome::Failed { reason } if reason.contains("timed out after 1s"))
        );
    }

    #[tokio::test]
    async fn a_hook_that_ignores_a_large_payload_times_out() {
        let dir = repo(&[]);
        std::fs::create_dir_all(&dir).unwrap();
        let hook = HookEntry {
            event: HookEvent::PreTool,
            command: vec![
                "sh".into(),
                "-c".into(),
                "head -c 200000 /dev/zero | tr '\\0' 'x'; sleep 60".into(),
            ],
            tools: Vec::new(),
            timeout_secs: Some(1),
        };
        let payload = serde_json::json!({ "input": "y".repeat(500_000) });
        let run = HookHelpers::run(&dir, &hook, &payload);
        let outcome = tokio::time::timeout(Duration::from_secs(20), run).await;
        assert!(
            matches!(&outcome, Ok(HookOutcome::Failed { reason }) if reason.contains("timed out")),
            "{outcome:?}"
        );
    }

    #[tokio::test]
    async fn payload_and_event_arrive_on_stdin() {
        // Key order is not fixed (serde_json `preserve_order` may be on): match each part.
        let script = r#"input=$(cat); case "$input" in *'"event":"pre_tool"'*) case "$input" in *'"name":"write_file"'*) echo got-it;; *) echo "missing: $input";; esac;; *) echo "missing: $input";; esac"#;
        assert_eq!(
            outcome(script, None).await,
            HookOutcome::Continue {
                context: Some("got-it".to_string())
            }
        );
    }

    #[tokio::test]
    async fn missing_program_fails_open() {
        let dir = repo(&[]);
        let h = HookEntry {
            event: HookEvent::TurnEnd,
            command: vec!["/nonexistent/hook".to_string()],
            tools: vec![],
            timeout_secs: None,
        };
        let out = HookHelpers::run(&dir, &h, &serde_json::json!({})).await;
        assert!(
            matches!(out, HookOutcome::Failed { reason } if reason.contains("could not start"))
        );
    }

    #[tokio::test]
    async fn list_shows_the_folder_and_the_last_result_of_each_hook() {
        let dir = repo(&[]);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let block = dir.join("block.sh");
        let note = dir.join("note.sh");
        std::fs::write(
            &block,
            "echo 'no writes today' >&2; echo second >&2; exit 2",
        )
        .unwrap();
        std::fs::write(&note, "echo 'see the style guide'").unwrap();
        let root_meta = serde_json::json!({ "hooks": [
            { "event": "pre_tool", "command": ["sh", block.display().to_string()], "tools": ["write_file"] } ] });
        let a_meta = serde_json::json!({ "hooks": [
            { "event": "turn_end", "command": ["sh", note.display().to_string()], "timeoutSecs": 5 },
            { "event": "post_tool", "command": ["/nonexistent/never-run"] } ] });
        std::fs::write(dir.join(".connor.jsonc"), root_meta.to_string()).unwrap();
        std::fs::write(dir.join("a/.connor.jsonc"), a_meta.to_string()).unwrap();
        let (hooks, warnings) = HookHelpers::collect(&dir, "a");
        assert!(warnings.is_empty(), "{warnings:?}");
        for hook in &hooks[..2] {
            HookHelpers::run(&dir, hook, &serde_json::json!({})).await;
        }
        let (views, _) = HookHelpers::list(&dir, "a");
        assert_eq!(views.len(), 3);
        assert_eq!(views[0].folder, ".");
        assert_eq!(views[0].tools, ["write_file"]);
        assert_eq!(views[0].timeout_secs, DEFAULT_TIMEOUT_SECS);
        let last = views[0].last.as_ref().unwrap();
        assert_eq!(last.result, HookResult::Blocked);
        assert_eq!(last.text, "no writes today…");
        assert!(last.at_ms > 0);
        assert_eq!(views[1].folder, "a");
        assert_eq!(views[1].timeout_secs, 5);
        let last = views[1].last.as_ref().unwrap();
        assert_eq!(last.result, HookResult::Context);
        assert_eq!(last.text, "see the style guide");
        assert_eq!(views[2].last, None, "never ran in this process");
    }

    #[test]
    fn matching_filters_by_event_and_tool() {
        let mk = |event, tools: &[&str]| HookEntry {
            event,
            command: vec!["x".to_string()],
            tools: tools.iter().map(ToString::to_string).collect(),
            timeout_secs: None,
        };
        let hooks = [
            mk(HookEvent::PreTool, &[]),
            mk(HookEvent::PreTool, &["write_file"]),
            mk(HookEvent::TurnEnd, &[]),
        ];
        assert_eq!(
            HookHelpers::matching(&hooks, HookEvent::PreTool, Some("read_file")).len(),
            1
        );
        assert_eq!(
            HookHelpers::matching(&hooks, HookEvent::PreTool, Some("write_file")).len(),
            2
        );
        assert_eq!(
            HookHelpers::matching(&hooks, HookEvent::TurnEnd, None).len(),
            1
        );
    }
}
