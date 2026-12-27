//! `/fleet` through the controller: a scripted model, no terminal.

use std::sync::Arc;

use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use super::FLEET_TITLE;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::state::PickKind;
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
async fn fleet_lists_a_blocked_thread_with_its_request_and_a_approves_it_once() {
    let root = connor_backend::scope::TestRepo::new("tui-fleet");
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::create_dir_all(root.join("b")).unwrap();
    let root = root.canonical();

    // Nothing needs the user yet.
    let mut empty = controller(&root, json!([]));
    type_line(&mut empty, "/fleet");
    let view = empty.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, FLEET_TITLE);
    assert_eq!(
        view.lines,
        vec!["No thread needs you or works now.".to_string()]
    );
    drop(empty);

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
    type_line(&mut c, "/fleet");
    let view = c.app.overlay.as_ref().unwrap();
    assert!(
        view.lines[0].starts_with("1 blocked · 0 error · 0 done · 0 working"),
        "{:?}",
        view.lines
    );
    let text = view.lines.join("\n");
    assert!(text.contains("blocked  update deps"), "{text}");
    assert!(text.contains("a · anthropic"), "{text}");
    assert!(text.contains("no worktree"), "{text}");
    assert!(text.contains("waits: Wants to edit b/x.txt"), "{text}");
    let picker = view.picker.as_ref().unwrap();
    assert_eq!(picker.kind, PickKind::Fleet);
    assert_eq!(picker.items.len(), 1);

    press(&mut c, KeyCode::Char('a'));
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    settle(&mut c).await;
    assert_eq!(std::fs::read_to_string(root.join("b/x.txt")).unwrap(), "hi");
    assert!(c.app.request.is_none());
}

#[test]
fn fleet_shows_a_blocked_grandchild_under_its_parent() {
    use std::collections::HashMap;

    use connor_backend::agent::{ThreadHeader, ThreadOrigin, ThreadRunStatus, ThreadSummary};

    let row = |id: &str, origin: ThreadOrigin, status| ThreadSummary {
        header: ThreadHeader {
            id: id.to_string(),
            goal: format!("goal {id}"),
            title: None,
            provider: "cli:fake".to_string(),
            model: "m".to_string(),
            effort: None,
            created_ms: 1,
            origin,
            worktree: None,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        },
        preview: None,
        last_reply: None,
        last_ms: 1,
        scope: Some("a".to_string()),
        status,
        usage: Default::default(),
        cost: Default::default(),
        rate_limit: None,
        stalled_secs: None,
        interrupted_wait: false,
    };
    let rows = vec![
        row("lead", ThreadOrigin::Root, ThreadRunStatus::Working),
        row(
            "child",
            ThreadOrigin::Spawned {
                parent: "lead".to_string(),
                call: "s1".to_string(),
            },
            ThreadRunStatus::Working,
        ),
        row(
            "grand",
            ThreadOrigin::Delegated {
                parent: "child".to_string(),
                call: "mcp-1".to_string(),
            },
            ThreadRunStatus::Blocked,
        ),
    ];
    let view = Controller::fleet_view(&rows, &HashMap::new(), 100);
    let text = view.lines.join("\n");
    assert!(text.contains("goal lead"), "{text}");
    assert!(text.contains("goal child"), "{text}");
    assert!(text.contains("goal grand"), "{text}");
    assert!(text.contains("blocked  goal grand"), "{text}");
    let ids: Vec<&str> = view
        .picker
        .as_ref()
        .unwrap()
        .items
        .iter()
        .map(|i| i.id.as_str())
        .collect();
    assert_eq!(ids, ["lead", "child", "grand"], "{text}");
}
