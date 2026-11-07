//! Plan mode (Shift+Tab, `/plan`), `!cmd` and the todo list through the controller.
//! Scripted model, no terminal.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use connor_backend::agent::{Approval, ThreadStore, TodoStatus};
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::transcript::{Entry, ToolStatus};
use crate::tui::{ScriptedTurn, TuiCommand};

fn repo() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "connor-tui-mode-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    dir.canonicalize().unwrap()
}

fn controller(root: &Path, turns: Value) -> Controller {
    let turns: Vec<ScriptedTurn> = serde_json::from_value(turns).unwrap();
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

fn key(c: &mut Controller, code: KeyCode, modifiers: KeyModifiers) {
    if let Some(action) = KeyMap::action(c.app.key_context(), KeyEvent::new(code, modifiers)) {
        c.dispatch(action);
    }
}

fn type_line(c: &mut Controller, line: &str) {
    for ch in line.chars() {
        key(c, KeyCode::Char(ch), KeyModifiers::NONE);
    }
    key(c, KeyCode::Enter, KeyModifiers::NONE);
}

async fn settle(c: &mut Controller) {
    while c.app.status.running {
        assert!(c.next().await, "bridge closed during a run");
    }
}

fn saved_thread(root: &Path, c: &Controller) -> connor_backend::agent::AgentThread {
    let id = c.app.status.thread_id.clone().unwrap();
    ThreadStore::new(root).load(&id).unwrap().1
}

#[tokio::test(flavor = "multi_thread")]
async fn shift_tab_and_plan_command_toggle_plan_mode_and_save_it() {
    let root = repo();
    let mut c = controller(&root, json!([]));
    // Before a thread exists, the mode is kept for the next new thread.
    key(&mut c, KeyCode::BackTab, KeyModifiers::SHIFT);
    assert!(c.app.status.plan);
    type_line(&mut c, "/new plan first");
    assert!(c.app.status.plan, "the new thread keeps plan mode");
    assert!(saved_thread(&root, &c).plan);

    key(&mut c, KeyCode::BackTab, KeyModifiers::SHIFT);
    assert!(!c.app.status.plan);
    assert!(!saved_thread(&root, &c).plan);

    type_line(&mut c, "/plan on");
    assert!(c.app.status.plan && saved_thread(&root, &c).plan);
    type_line(&mut c, "/plan maybe");
    assert_eq!(
        c.app.flash.as_deref(),
        Some("`/plan maybe`: use /plan [on|off]")
    );
    c.app.input.take();
    type_line(&mut c, "/plan off");
    assert!(!c.app.status.plan && !saved_thread(&root, &c).plan);
}

#[tokio::test(flavor = "multi_thread")]
async fn bang_runs_through_the_gate_and_becomes_a_note() {
    let root = repo();
    let mut c = controller(&root, json!([]));

    // An allowlisted command runs at once; the output waits for the next message.
    type_line(&mut c, "!ls a");
    assert!(c.app.status.running);
    settle(&mut c).await;
    assert!(c.app.transcript.entries.iter().any(|e| matches!(
        e,
        Entry::Tool(t) if t.name == "run_command" && t.status == ToolStatus::Ok
            && t.result.as_deref().is_some_and(|r| r.contains("f.txt"))
    )));
    let thread = saved_thread(&root, &c);
    let note = format!("{:?}", thread.messages.last().unwrap().content);
    assert!(
        note.contains("[command] $ ls a") && note.contains("f.txt"),
        "{note}"
    );

    // Another command needs approval: the prompt opens; allow once runs it.
    type_line(&mut c, "!touch a/new.txt");
    settle(&mut c).await;
    assert!(
        matches!(&c.app.modal, Some(Approval::Command { argv }) if argv == &["touch", "a/new.txt"]),
        "{:?}",
        c.app.modal
    );
    key(&mut c, KeyCode::Char('o'), KeyModifiers::NONE);
    settle(&mut c).await;
    assert!(c.app.modal.is_none());
    assert!(root.join("a/new.txt").exists());
    let thread = saved_thread(&root, &c);
    assert!(thread.pending.is_none());
    let note = format!("{:?}", thread.messages.last().unwrap().content);
    assert!(note.contains("[command] $ touch a/new.txt"), "{note}");

    // Plan mode refuses a write command without asking and adds no note.
    type_line(&mut c, "/plan on");
    type_line(&mut c, "!touch a/other.txt");
    settle(&mut c).await;
    assert!(c.app.modal.is_none() && !root.join("a/other.txt").exists());
    assert!(c.app.transcript.entries.iter().any(|e| matches!(
        e,
        Entry::Tool(t) if t.status == ToolStatus::Failed
            && t.result.as_deref().is_some_and(|r| r.contains("plan mode is on"))
    )));
    let note = format!("{:?}", saved_thread(&root, &c).messages);
    assert!(!note.contains("a/other.txt"), "{note}");

    // `!!` sends a message; an open quote is a footer error and keeps the input.
    type_line(&mut c, "!echo 'open");
    assert_eq!(c.app.flash.as_deref(), Some("`!`: a quote is not closed"));
    assert_eq!(c.app.input.text(), "!echo 'open");
}

#[tokio::test(flavor = "multi_thread")]
async fn todo_tool_updates_the_checklist_and_ctrl_t_folds_it() {
    let root = repo();
    let mut c = controller(
        &root,
        json!([
            { "content": [{ "type": "tool_use", "id": "c1", "name": "todo", "input": { "items": [
                { "text": "read f.txt", "status": "done" },
                { "text": "summarize it", "status": "in_progress" } ] } }],
              "stop": "tool_use" },
            { "content": [{ "type": "text", "text": "ok" }], "stop": "end_turn" }
        ]),
    );
    type_line(&mut c, "plan it");
    settle(&mut c).await;
    assert_eq!(c.app.todos.len(), 2);
    assert_eq!(c.app.todos[1].status, TodoStatus::InProgress);
    assert_eq!(saved_thread(&root, &c).todos, c.app.todos);

    key(&mut c, KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert!(c.app.todos_hidden);
    key(&mut c, KeyCode::Char('t'), KeyModifiers::CONTROL);
    assert!(!c.app.todos_hidden);

    // Reopening the thread shows its saved list.
    let id = c.app.status.thread_id.clone().unwrap();
    c.app.todos.clear();
    c.open_thread(&id).unwrap();
    assert_eq!(c.app.todos.len(), 2);
}
