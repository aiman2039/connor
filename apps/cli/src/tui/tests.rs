//! One scripted turn through the controller and the bridge: send, permission prompt,
//! allow once, finish. No model, no terminal.

use std::path::PathBuf;
use std::sync::Arc;

use connor_backend::agent::{Approval, ThreadStore};
use connor_backend::llm::{ModelSettings, Provider};
use serde_json::json;

use super::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use super::keys::{Action, Focus, KeyMap};
use super::transcript::{Entry, ToolStatus};
use super::{ScriptedTurn, TuiCommand};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn repo() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("connor-tui-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    dir.canonicalize().unwrap()
}

fn controller(root: &std::path::Path) -> Controller {
    let turns: Vec<ScriptedTurn> = serde_json::from_value(json!([
        { "content": [{ "type": "tool_use", "id": "c1", "name": "write_file",
                        "input": { "path": "b/x.txt", "content": "hi" } }],
          "stop": "tool_use" },
        { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }
    ]))
    .unwrap();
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

/// Applies run messages until the run ends.
async fn settle(c: &mut Controller) {
    while c.app.status.running {
        assert!(c.next().await, "bridge closed during a run");
    }
}

fn press(c: &mut Controller, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = KeyMap::action(c.app.key_context(), key) {
        c.dispatch(action);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_turn_with_a_permission_prompt() {
    let root = repo();
    let mut c = controller(&root);
    assert_eq!(c.app.focus, Focus::Input);
    for ch in "write it".chars() {
        press(&mut c, KeyCode::Char(ch));
    }
    press(&mut c, KeyCode::Enter);
    assert!(c.app.status.running, "send starts a background run");
    settle(&mut c).await;

    assert!(
        matches!(&c.app.modal, Some(Approval::Write { path, .. }) if path == "b/x.txt"),
        "modal: {:?}",
        c.app.modal
    );
    assert!(c.app.transcript.entries.iter().any(|e| matches!(
        e,
        Entry::Tool(t) if t.name == "write_file" && t.status == ToolStatus::Waiting
    )));
    // Keys other than o/a/d do nothing while the prompt is open.
    press(&mut c, KeyCode::Char('x'));
    assert!(c.app.modal.is_some() && c.app.input.text().is_empty());

    press(&mut c, KeyCode::Char('o'));
    assert!(c.app.modal.is_none());
    settle(&mut c).await;

    assert_eq!(std::fs::read_to_string(root.join("b/x.txt")).unwrap(), "hi");
    let entries = &c.app.transcript.entries;
    assert_eq!(entries[0], Entry::User("write it".into()));
    assert!(entries.iter().any(|e| matches!(
        e,
        Entry::Tool(t) if t.status == ToolStatus::Ok
    )));
    assert_eq!(entries.last(), Some(&Entry::Assistant("done".into())));

    // The thread is saved and listed; reopening it shows the same history.
    let headers = ThreadStore::new(&root).list().unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(c.app.threads.len(), 1);
    c.dispatch(Action::FocusPrev);
    c.dispatch(Action::FocusPrev);
    assert_eq!(c.app.focus, Focus::Threads);
    c.dispatch(Action::Open);
    assert!(
        c.app
            .transcript
            .entries
            .contains(&Entry::Assistant("done".into()))
    );

    // Fork after the last finished reply: a child thread in the tree.
    c.dispatch(Action::FocusPrev);
    c.dispatch(Action::Fork);
    assert_eq!(c.app.threads.len(), 2);
    assert_eq!(c.app.threads[1].depth, 1);
    let _ = std::fs::remove_dir_all(&root);
}
