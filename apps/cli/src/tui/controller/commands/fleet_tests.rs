//! `/fleet` through the controller: a scripted model, no terminal.

use std::sync::Arc;

use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::{KeyMap, View};
use crate::tui::tree::ThreadGroup;
use crate::tui::{ScriptedTurn, TuiCommand};

fn controller(root: &std::path::Path, turns: serde_json::Value) -> Controller {
    let turns: Vec<ScriptedTurn> = serde_json::from_value(turns).unwrap();
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "update deps".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(turns))),
        max_steps: 10,
        compact_at_tokens: 0,
    })
}

fn press(c: &mut Controller, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = KeyMap::action(c.app.key_context(), key) {
        c.dispatch(action);
    }
}

fn type_line(c: &mut Controller, line: &str) {
    for ch in line.chars() {
        press(c, KeyCode::Char(ch));
    }
    press(c, KeyCode::Enter);
}

async fn settle(c: &mut Controller) {
    while c.app.status.running {
        assert!(c.next().await, "bridge closed during a run");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_shows_what_a_blocked_thread_waits_for_and_its_menu_allows_it_once() {
    let root = connor_backend::scope::TestRepo::new("tui-fleet");
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::create_dir_all(root.join("b")).unwrap();
    let root = root.canonical();

    // One process leaves a thread waiting for a write outside its scope.
    let mut first = controller(
        &root,
        json!([{ "content": [{ "type": "tool_use", "id": "c1", "name": "write_file",
                                "input": { "path": "b/x.txt", "content": "hi" } }],
                  "stop": "tool_use" }]),
    );
    type_line(&mut first, "write it");
    settle(&mut first).await;
    assert!(first.app.request.is_some());
    drop(first);

    // Another one sees it on the board and approves it from there.
    let mut c = controller(
        &root,
        json!([{ "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" }]),
    );
    assert_eq!(c.app.waiting(), 1, "the top bar counts it on every view");
    type_line(&mut c, "/fleet");
    assert_eq!(c.app.view, View::Threads);
    let row = &c.app.threads[0];
    assert_eq!(row.label, "Update deps");
    assert_eq!(row.group, ThreadGroup::Needs);
    assert_eq!(row.reason, "Wants to edit b/x.txt");

    press(&mut c, KeyCode::Char('/'));
    c.choose("Allow it once").unwrap();
    assert_eq!(c.app.view, View::Chat, "it goes on here, on screen");
    settle(&mut c).await;
    assert_eq!(std::fs::read_to_string(root.join("b/x.txt")).unwrap(), "hi");
    assert!(c.app.request.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_of_the_list_is_found_hidden_and_deleted_without_opening_it() {
    let root = connor_backend::scope::TestRepo::new("tui-fleet-menu");
    std::fs::create_dir_all(root.join("a")).unwrap();
    let root = root.canonical();
    let mut c = controller(&root, json!([]));
    type_line(&mut c, "/new first");
    type_line(&mut c, "/new second");
    let open = c.app.status.thread_id.clone();

    press(&mut c, KeyCode::Tab);
    press(&mut c, KeyCode::Tab);
    assert_eq!(c.app.view, View::Threads);
    for ch in "first".chars() {
        press(&mut c, KeyCode::Char(ch));
    }
    let first = c.app.selected_thread().unwrap();
    assert_ne!(Some(&first), open.as_ref());
    press(&mut c, KeyCode::Char('/'));
    c.choose("Hide it").unwrap();
    assert!(c.app.threads.iter().all(|r| r.id != first));
    // Esc drops the filter, then goes back to the chat.
    press(&mut c, KeyCode::Esc);
    assert_eq!(
        (c.app.view, c.app.thread_query.as_str()),
        (View::Threads, "")
    );

    c.show_archived = true;
    c.refresh_threads();
    let at = c.app.threads.iter().position(|r| r.id == first).unwrap();
    c.app.thread_cursor = at;
    press(&mut c, KeyCode::Char('/'));
    c.choose("Delete it").unwrap();
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.threads.len(), 2, "Enter keeps it");
    press(&mut c, KeyCode::Char('/'));
    c.choose("Delete it").unwrap();
    c.choose("Delete it for good").unwrap();
    assert_eq!(c.app.threads.len(), 1);
    assert_eq!(c.app.status.thread_id, open, "the open thread stays");
    press(&mut c, KeyCode::Esc);
    assert_eq!(c.app.view, View::Chat);
}
