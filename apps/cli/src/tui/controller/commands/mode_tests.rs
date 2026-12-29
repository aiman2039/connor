//! Plan mode (Shift+Tab, `/plan`), `!cmd` and the todo list through the controller.
//! Scripted model, no terminal.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::{Approval, ThreadStore, TodoStatus};
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::transcript::{Entry, ToolStatus};
use crate::tui::{ScriptedTurn, TuiCommand};

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-mode");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    dir.canonical()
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
            instance: None,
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
    type_line(&mut c, "/plan on");
    assert!(c.app.status.plan, "{:?}", c.app.flash);
    type_line(&mut c, "/plan off");
    assert!(!c.app.status.plan, "{:?}", c.app.flash);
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

    // The mode of an open thread stays with it: a new thread may edit.
    type_line(&mut c, "/plan on");
    let planned = c.app.status.thread_id.clone().unwrap();
    type_line(&mut c, "/new edit now");
    assert!(!c.app.status.plan && !saved_thread(&root, &c).plan);
    c.open_thread(&planned).unwrap();
    assert!(c.app.status.plan);
    c.leave_thread().unwrap();
    assert!(!c.app.status.plan, "the start screen starts without it");
    assert_eq!(c.app.recent_cursor, None, "the recent threads are closed");

    // Enter on the empty start screen opens nothing; ↓ chooses a thread first.
    let mut c = controller(&root, json!([]));
    c.refresh_threads();
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(c.app.status.thread_id.is_none());
    key(&mut c, KeyCode::Down, KeyModifiers::NONE);
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    assert!(c.app.status.thread_id.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn recent_threads_show_on_request_and_close_with_any_other_key() {
    let root = repo();
    let mut first = controller(&root, json!([]));
    type_line(&mut first, "/new one");
    first.leave_thread().unwrap();
    let starts: [fn(&mut Controller); 3] = [
        |c| key(c, KeyCode::Char('h'), KeyModifiers::NONE),
        |c| key(c, KeyCode::Esc, KeyModifiers::NONE),
        |c| type_line(c, "/plan on"),
    ];
    for start in starts {
        let mut c = controller(&root, json!([]));
        c.refresh_threads();
        assert_eq!(c.app.recent_cursor, None, "nobody asked for them");
        key(&mut c, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(c.app.recent_cursor, Some(0));
        start(&mut c);
        c.app.input.take();
        c.refresh_threads();
        assert_eq!(c.app.recent_cursor, None);
        key(&mut c, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(c.app.recent_cursor, Some(0), "↓ opens them again");
    }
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
        matches!(c.app.request.as_ref().and_then(|r| r.approval.as_ref()), Some(Approval::Command { argv }) if argv == &["touch", "a/new.txt"]),
        "{:?}",
        c.app.request
    );
    key(&mut c, KeyCode::Enter, KeyModifiers::NONE);
    settle(&mut c).await;
    assert!(c.app.request.is_none());
    assert!(root.join("a/new.txt").exists());
    let thread = saved_thread(&root, &c);
    assert!(thread.pending.is_none());
    let note = format!("{:?}", thread.messages.last().unwrap().content);
    assert!(note.contains("[command] $ touch a/new.txt"), "{note}");

    // Plan mode refuses a write command without asking and adds no note.
    type_line(&mut c, "/plan on");
    type_line(&mut c, "!touch a/other.txt");
    settle(&mut c).await;
    assert!(c.app.request.is_none() && !root.join("a/other.txt").exists());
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
async fn todo_tool_updates_the_checklist_and_reopening_keeps_it() {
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

    // Ctrl+O shows what the tools printed, and hides it again.
    key(&mut c, KeyCode::Char('o'), KeyModifiers::CONTROL);
    assert!(c.app.transcript.show_output);
    key(&mut c, KeyCode::Char('o'), KeyModifiers::CONTROL);
    assert!(!c.app.transcript.show_output);

    // Reopening the thread shows its saved list.
    let id = c.app.status.thread_id.clone().unwrap();
    c.app.todos.clear();
    c.open_thread(&id).unwrap();
    assert_eq!(c.app.todos.len(), 2);
}
