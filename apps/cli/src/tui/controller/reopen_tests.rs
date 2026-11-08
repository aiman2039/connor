//! A reopened thread shows what the live run showed: the same lines (`!cmd`, `@path`,
//! notices) and the same token counts as `/status`. Scripted model, no terminal.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use super::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::TuiCommand;
use crate::tui::keys::KeyMap;
use crate::tui::transcript::{Entry, ToolStatus};

fn repo() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "connor-tui-reopen-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    dir.canonicalize().unwrap()
}

fn controller(root: &Path, turns: Value) -> Controller {
    let turns = serde_json::from_value(turns).unwrap();
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(turns))),
        max_steps: 10,
        compact_at_tokens: 0,
    })
}

fn type_line(c: &mut Controller, line: &str) {
    for ch in line.chars() {
        press(c, KeyCode::Char(ch));
    }
    press(c, KeyCode::Enter);
}

fn press(c: &mut Controller, code: KeyCode) {
    let event = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = KeyMap::action(c.app.key_context(), event) {
        c.dispatch(action);
    }
}

async fn settle(c: &mut Controller) {
    while c.app.status.running {
        assert!(c.next().await, "bridge closed during a run");
    }
}

/// Leaves the thread and opens it again from its log.
fn reopen(c: &mut Controller) -> String {
    let id = c.app.status.thread_id.clone().unwrap();
    type_line(c, "/new");
    assert_ne!(c.app.status.thread_id.as_deref(), Some(id.as_str()));
    c.open_thread(&id).unwrap();
    id
}

/// The `/status` line about the context.
fn status_context(c: &mut Controller) -> String {
    type_line(c, "/status");
    let overlay = c.app.overlay.take().unwrap();
    overlay
        .lines
        .into_iter()
        .find(|l| l.starts_with("Context"))
        .unwrap()
}

/// Entries without the run-specific tool ids (a `!cmd` call id is random live).
fn shown(entries: &[Entry]) -> Vec<Entry> {
    entries
        .iter()
        .map(|entry| match entry {
            Entry::Tool(tool) => {
                let mut tool = tool.clone();
                tool.id = String::new();
                tool.result = tool.result.map(|r| r.trim_end().to_string());
                Entry::Tool(tool)
            }
            other => other.clone(),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn reopened_thread_keeps_its_tokens_and_status_agrees() {
    let root = repo();
    let usage = |input: u64, output: u64| json!({ "input_tokens": input, "output_tokens": output, "cache_read_tokens": 0, "cache_write_tokens": 0 });
    let mut c = controller(
        &root,
        json!([
            { "content": [{ "type": "text", "text": "one" }], "stop": "end_turn", "usage": usage(100, 20) },
            { "content": [{ "type": "text", "text": "two" }], "stop": "end_turn", "usage": usage(200, 57) },
        ]),
    );
    type_line(&mut c, "first");
    settle(&mut c).await;
    type_line(&mut c, "second");
    settle(&mut c).await;
    let live = c.app.transcript.tokens;
    assert_eq!(live.context, 257, "the last call: 200 in + 57 out");
    assert_eq!(
        (live.usage.input_tokens, live.usage.output_tokens),
        (300, 77)
    );
    assert_eq!(
        status_context(&mut c),
        "Context    257 on the last call; never compacts automatically"
    );

    reopen(&mut c);
    assert_eq!(
        c.app.transcript.tokens, live,
        "the footer shows the saved counts"
    );
    assert_eq!(
        status_context(&mut c),
        "Context    257 on the last call; never compacts automatically"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn reopened_thread_shows_commands_mentions_and_notices_as_live() {
    let root = repo();
    let mut c = controller(
        &root,
        json!([
            { "content": [{ "type": "text", "text": "read it" }], "stop": "end_turn" },
            { "content": [{ "type": "text", "text": "cut off" }], "stop": "max_tokens" },
        ]),
    );
    type_line(&mut c, "!ls a");
    settle(&mut c).await;
    for ch in "look at @a/f.txt".chars() {
        press(&mut c, KeyCode::Char(ch));
    }
    // Esc closes the file picker; Enter sends.
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    type_line(&mut c, "go on");
    settle(&mut c).await;
    // The script has no third reply: the run fails, and the log keeps the error.
    type_line(&mut c, "and more");
    settle(&mut c).await;
    let live = shown(&c.app.transcript.entries);
    assert!(
        matches!(&live[..3], [
            Entry::User(cmd),
            Entry::Tool(tool),
            Entry::Notice(attached),
        ] if cmd == "! ls a"
            && tool.name == "run_command"
            && tool.status == ToolStatus::Ok
            && attached == "attached: 1 file (a/f.txt)"),
        "{live:?}"
    );
    assert!(
        live.iter()
            .any(|e| matches!(e, Entry::Notice(n) if n == "stopped: output token limit"))
    );
    assert!(
        live.iter()
            .any(|e| matches!(e, Entry::Notice(n) if n.starts_with("error: "))),
        "{live:?}"
    );

    reopen(&mut c);
    let reopened = shown(&c.app.transcript.entries);
    assert_eq!(reopened, live);
    let _ = std::fs::remove_dir_all(&root);
}
