//! Executable hooks configured in `.connor.jsonc` `hooks`.
//!
//! Protocol: the hook's argv runs from the repo root (no shell) with the event as JSON on
//! stdin. Exit 0 = continue; stdout may be a JSON object `{"decision":"block","reason":…}`
//! or `{"context":…}`, or plain text used as context. Exit 2 = block, stderr is the reason.
//! Any other exit, a timeout, or a spawn error is reported and never blocks (fail-open).

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::scope::{HookEntry, HookEvent, META_FILE, ScopeHelpers};

const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TEXT_BYTES: usize = 10_000;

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
        let mut hooks = Vec::new();
        let mut warnings = Vec::new();
        for folder in ScopeHelpers::folder_chain(scope) {
            match ScopeHelpers::read_connor_meta(workspace_root, &folder) {
                Ok(Some(meta)) => hooks.extend(meta.hooks),
                Ok(None) => {}
                Err(err) => {
                    warnings.push(format!("hooks in `{folder}/{META_FILE}` ignored: {err}"));
                }
            }
        }
        (hooks, warnings)
    }

    /// Runs one hook. `payload` is a JSON object; `"event"` is added to it.
    pub async fn run(workspace_root: &Path, hook: &HookEntry, payload: &Value) -> HookOutcome {
        let Some((program, args)) = hook.command.split_first() else {
            return HookOutcome::Failed {
                reason: "hook has an empty command".to_string(),
            };
        };
        let label = hook.command.join(" ");
        let mut input = payload.clone();
        if let Some(map) = input.as_object_mut() {
            map.insert(
                "event".to_string(),
                serde_json::to_value(hook.event).unwrap_or(Value::Null),
            );
        }
        let child = tokio::process::Command::new(program)
            .args(args)
            .current_dir(workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(err) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` could not start: {err}"),
                };
            }
        };
        if let Some(mut stdin) = child.stdin.take() {
            // A hook that ignores stdin may exit first; a broken pipe is not an error.
            let _ = stdin.write_all(input.to_string().as_bytes()).await;
        }
        let timeout = Duration::from_secs(hook.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS));
        let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Err(_) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` timed out after {}s", timeout.as_secs()),
                };
            }
            Ok(Err(err)) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` failed: {err}"),
                };
            }
            Ok(Ok(output)) => output,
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
