#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
)]
//! Replays a recorded session through the full agent runner: real tools against a
//! temporary repo, model turns from `tests/fixtures/replay/edit_in_scope/`.
//!
//! Regenerate the fixture (scripted, no provider call):
//! `cargo test -p connor-backend --test it -- --ignored record_edit_in_scope`

use std::path::{Path, PathBuf};

use connor_backend::agent::{AgentRunner, AgentThread, RunEnd};
use connor_backend::config::HarnessConfig;
use connor_backend::llm::{
    ContentBlock, Message, ModelClient, ModelResponse, RecordingClient, ReplayClient, Role,
    ScriptedClient, StopReason, Usage,
};
use serde_json::json;

const FIXTURE: &str = "edit_in_scope";
const PROMPT: &str = "Make a/f.txt say hello world.";

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/replay")
        .join(FIXTURE)
}

/// A fresh repo: root rules, scope `a` with one file. Its path differs on every run.
fn repo(tag: &str) -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new(&format!("replay-it-{tag}")).canonical();
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("AGENTS.md"), "Root rule: keep files short.\n").unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    dir
}

async fn run(client: &ModelClient, root: &Path) -> (RunEnd, AgentThread) {
    let config = HarnessConfig::default();
    let runner = AgentRunner {
        client,
        workspace_root: root,
        config: &config,
        model: "recorded-model",
        limits: connor_backend::agent::RunLimits {
            max_tokens: 1000,
            max_steps: 8,
            compact_at_tokens: 0,
            permissions: connor_backend::agent::PermissionMode::Ask,
        },
        saver: None,
        threads: None,
    };
    let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "Greet".to_string());
    let end = runner.send(&mut thread, PROMPT, &mut |_| {}).await.unwrap();
    (end, thread)
}

fn reply(content: Vec<ContentBlock>, stop: StopReason) -> ModelResponse {
    ModelResponse {
        message: Message {
            role: Role::Assistant,
            content,
            raw: None,
        },
        stop,
        usage: Usage {
            input_tokens: 120,
            output_tokens: 20,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        },
        notices: Vec::new(),
    }
}

fn tool_use(id: &str, name: &str, input: serde_json::Value) -> ModelResponse {
    reply(
        vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input,
        }],
        StopReason::ToolUse,
    )
}

#[tokio::test]
#[ignore = "rewrites the committed fixture"]
async fn record_edit_in_scope() {
    let dir = fixture_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let script = ScriptedClient::new(vec![
        tool_use("call_1", "read_file", json!({ "path": "a/f.txt" })),
        tool_use(
            "call_2",
            "edit_file",
            json!({ "path": "a/f.txt", "old_string": "hello", "new_string": "hello world" }),
        ),
        reply(
            vec![ContentBlock::Text {
                text: "a/f.txt now says hello world.".to_string(),
            }],
            StopReason::EndTurn,
        ),
    ]);
    let client =
        ModelClient::Recording(RecordingClient::new(ModelClient::Scripted(script), &dir).unwrap());
    let root = repo("record");
    let (end, _) = run(&client, &root).await;
    assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
}

#[tokio::test]
async fn replays_edit_in_scope_through_the_runner() {
    let replay = ReplayClient::load(&fixture_dir()).unwrap();
    assert_eq!(replay.remaining(), 3);
    let client = ModelClient::Replay(replay);
    let root = repo("replay");

    let (end, thread) = run(&client, &root).await;

    assert_eq!(end, RunEnd::Done(StopReason::EndTurn));
    assert_eq!(
        std::fs::read_to_string(root.join("a/f.txt")).unwrap(),
        "hello world\n"
    );
    let results: Vec<(String, bool)> = thread
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0], ("     1\thello\n".to_string(), false));
    assert!(!results[1].1, "edit failed: {}", results[1].0);
    let ModelClient::Replay(replay) = &client else {
        unreachable!()
    };
    assert_eq!(replay.remaining(), 0);
}

#[tokio::test]
async fn replay_rejects_a_changed_prompt() {
    let client = ModelClient::Replay(ReplayClient::load(&fixture_dir()).unwrap());
    let root = repo("changed");
    std::fs::write(root.join("AGENTS.md"), "Different rule.\n").unwrap();
    let config = HarnessConfig::default();
    let runner = AgentRunner {
        client: &client,
        workspace_root: &root,
        config: &config,
        model: "recorded-model",
        limits: connor_backend::agent::RunLimits {
            max_tokens: 1000,
            max_steps: 8,
            compact_at_tokens: 0,
            permissions: connor_backend::agent::PermissionMode::Ask,
        },
        saver: None,
        threads: None,
    };
    let mut thread = AgentThread::new("t1".to_string(), "a".to_string(), "Greet".to_string());
    let err = runner
        .send(&mut thread, PROMPT, &mut |_| {})
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("0001.json") && err.contains("system prompt differs"),
        "{err}"
    );
}
