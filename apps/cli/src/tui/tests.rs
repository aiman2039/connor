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
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "connor-tui-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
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

fn type_text(c: &mut Controller, text: &str) {
    for ch in text.chars() {
        press(c, KeyCode::Char(ch));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn slash_popup_completes_and_commands_run_instead_of_sending() {
    let root = repo();
    let mut c = controller(&root);

    // `/` lists every terminal command; Tab completes, Esc closes, typing reopens.
    press(&mut c, KeyCode::Char('/'));
    let all = c.app.popup_matches().len();
    assert!(all >= 6, "popup lists {all} commands");
    press(&mut c, KeyCode::Down);
    assert_eq!(c.app.popup.selected, 1);
    type_text(&mut c, "th");
    assert_eq!(c.app.popup_selection().map(|s| s.name), Some("threads"));
    press(&mut c, KeyCode::Tab);
    assert_eq!(c.app.input.text(), "/threads");
    press(&mut c, KeyCode::Esc);
    assert!(c.app.popup_matches().is_empty(), "Esc closes the popup");
    press(&mut c, KeyCode::Backspace);
    assert!(!c.app.popup_matches().is_empty(), "typing opens it again");
    c.app.input.take();

    // Unknown command: footer error with a suggestion; the input stays.
    type_text(&mut c, "/hepl");
    press(&mut c, KeyCode::Enter);
    assert_eq!(
        c.app.flash.as_deref(),
        Some("unknown command `/hepl`; did you mean `/help`?")
    );
    assert_eq!(c.app.input.text(), "/hepl");
    assert!(
        c.app
            .transcript
            .entries
            .iter()
            .all(|e| !matches!(e, Entry::User(_)))
    );
    c.app.input.take();

    // `?` on an empty input and `/help new` open the help overlay; q closes it.
    press(&mut c, KeyCode::Char('?'));
    assert_eq!(
        c.app.overlay.as_ref().map(|o| o.title.as_str()),
        Some("Help")
    );
    press(&mut c, KeyCode::Char('q'));
    assert!(c.app.overlay.is_none());
    type_text(&mut c, "/help new");
    press(&mut c, KeyCode::Enter);
    let help = c.app.overlay.take().unwrap().lines.join("\n");
    assert!(help.contains("/new [goal]"), "{help}");

    // `/new <goal>` starts a thread with that goal and never reaches the model.
    type_text(&mut c, "/new fix the parser");
    press(&mut c, KeyCode::Enter);
    let headers = ThreadStore::new(&root).list().unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].goal, "fix the parser");
    assert!(!c.app.status.running && c.app.input.text().is_empty());

    // Enter on the popup runs the selected command: `/thr` → `/threads`.
    type_text(&mut c, "/thr");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.focus, Focus::Threads);
    c.app.focus = Focus::Input;

    // `//` sends a literal `/` to the model.
    type_text(&mut c, "//etc is a folder");
    press(&mut c, KeyCode::Enter);
    assert!(c.app.status.running);
    let sent = Entry::User("/etc is a folder".into());
    assert!(c.app.transcript.entries.contains(&sent));

    // During a run: read-only commands run, mutating ones are refused.
    type_text(&mut c, "/new");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    assert!(
        c.app
            .flash
            .as_deref()
            .is_some_and(|f| f.contains("a run is in progress")),
        "{:?}",
        c.app.flash
    );
    assert_eq!(c.app.input.text(), "/new");
    c.app.input.take();
    type_text(&mut c, "/help");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    assert!(c.app.overlay.take().is_some());
    settle(&mut c).await;

    // `/clear` empties the view only; opening the thread shows the history again.
    c.dispatch(Action::Decide(connor_backend::agent::Decision::Deny));
    settle(&mut c).await;
    type_text(&mut c, "/clear");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.transcript.entries.len(), 1);
    let id = c.app.status.thread_id.clone().unwrap();
    c.open_thread(&id).unwrap();
    assert!(c.app.transcript.entries.contains(&sent));

    // `/exit` is `/quit`.
    type_text(&mut c, "/exit");
    press(&mut c, KeyCode::Enter);
    assert!(c.done());
    let _ = std::fs::remove_dir_all(&root);
}
