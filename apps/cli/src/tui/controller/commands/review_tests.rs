//! `/review` and `/bisect` through the controller, with a scripted model.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use connor_backend::agent::ThreadStore;
use connor_backend::llm::{ModelSettings, Provider};
use connor_backend::queue::QueueStore;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use crate::tui::TuiCommand;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::state::PickKind;
use crate::tui::transcript::Entry;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A git repo with components `.` and `a`; `.connor-state` is ignored.
fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-review");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join(".gitignore"), ".connor-state/\n").unwrap();
    std::fs::write(dir.join(".connor.jsonc"), "{}").unwrap();
    std::fs::write(dir.join("a/.connor.jsonc"), r#"{ "title": "a" }"#).unwrap();
    std::fs::write(dir.join("a/f.txt"), "one\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "base"],
    ] {
        git(&dir, args);
    }
    dir.canonical()
}

fn reply(value: &serde_json::Value) -> serde_json::Value {
    json!({ "content": [{ "type": "text", "text": value.to_string() }], "stop": "end_turn" })
}

fn controller(root: &Path, replies: Vec<serde_json::Value>) -> Controller {
    let turns = serde_json::from_value(serde_json::Value::Array(replies)).unwrap();
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "tidy a".into(),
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

fn notices(c: &Controller) -> Vec<String> {
    c.app
        .transcript
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Notice(n) => Some(n.clone()),
            _ => None,
        })
        .collect()
}

/// Ticks until the overlay's picker has `kind` and `ready` holds.
async fn wait_for(
    c: &mut Controller,
    kind: PickKind,
    ready: impl Fn(&Controller) -> bool,
) -> Result<(), String> {
    for _ in 0..500 {
        c.drain();
        let shown = c
            .app
            .overlay
            .as_ref()
            .and_then(|v| v.picker.as_ref())
            .is_some_and(|p| p.kind == kind);
        if shown && ready(c) {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(format!(
        "no {kind:?} overlay; overlay {:?}; notices {:?}",
        c.app.overlay.as_ref().map(|v| v.lines.clone()),
        notices(c)
    ))
}

fn overlay_text(c: &Controller) -> String {
    c.app.overlay.as_ref().unwrap().lines.join("\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn review_shows_findings_snippets_and_sends_them_as_context() {
    let root = repo();
    std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
    let findings = json!({ "findings": [
        { "file": "a/f.txt", "line": 2, "severity": "low", "title": "Typo", "detail": "two?" },
        { "file": "a/f.txt", "line": 1, "severity": "high", "title": "Wrong value", "detail": "one is wrong", "suggestion": "use 1" }
    ]});
    let mut c = controller(&root, vec![reply(&findings)]);
    type_line(&mut c, "/new");

    // A thread in the main tree needs a base.
    type_line(&mut c, "/review");
    assert!(c.app.flash.as_deref().unwrap().contains("/review <rev>"));
    press(&mut c, KeyCode::Esc);
    let _ = c.app.input.take();

    type_line(&mut c, "/review HEAD");
    assert!(overlay_text(&c).contains("Reviewing the working tree vs HEAD"));
    wait_for(&mut c, PickKind::ReviewFindings, |_| true)
        .await
        .unwrap();
    let text = overlay_text(&c);
    assert!(text.contains("2 finding(s)"), "{text}");
    let high = text.find("[HIGH] L1 Wrong value").unwrap();
    let low = text.find("[low] L2 Typo").unwrap();
    assert!(high < low, "most severe first: {text}");
    assert!(text.contains("fix: use 1"), "{text}");

    press(&mut c, KeyCode::Enter);
    let snippet = c.app.overlay.as_ref().unwrap();
    assert_eq!(snippet.title, "a/f.txt:1");
    assert!(snippet.lines.iter().any(|l| l.starts_with(">    1  one")));
    // Esc goes back to the findings; the last row sends them.
    press(&mut c, KeyCode::Esc);
    assert!(overlay_text(&c).contains("2 finding(s)"));
    for _ in 0..9 {
        press(&mut c, KeyCode::Down);
    }
    press(&mut c, KeyCode::Enter);
    assert!(c.app.overlay.is_none());
    let id = c.app.status.thread_id.clone().unwrap();
    let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
    let pending = thread.pending_context().unwrap();
    assert!(
        pending.contains("1. [high] a/f.txt:1 — Wrong value"),
        "{pending}"
    );
    assert!(pending.contains("Suggestion: use 1"), "{pending}");
    assert!(notices(&c).iter().any(|n| n.contains("fix these")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_stays_with_its_thread() {
    let root = repo();
    std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
    let finding = |title: &str| {
        reply(&json!({ "findings": [
            { "file": "a/f.txt", "line": 1, "severity": "high", "title": title, "detail": "d" }
        ]}))
    };
    let mut c = controller(&root, vec![finding("Of the first"), finding("Again")]);
    type_line(&mut c, "/new");
    let first = c.app.status.thread_id.clone().unwrap();
    type_line(&mut c, "/review HEAD");
    wait_for(&mut c, PickKind::ReviewFindings, |_| true)
        .await
        .unwrap();
    press(&mut c, KeyCode::Esc);

    // A second review of the first thread ends while another thread is open.
    type_line(&mut c, "/review HEAD");
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/new");
    let second = c.app.status.thread_id.clone().unwrap();
    assert_ne!(first, second);
    for _ in 0..500 {
        c.drain();
        if notices(&c).iter().any(|n| n.contains("review of thread")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let said = notices(&c);
    assert!(said.iter().any(|n| n.contains(&first)), "{said:?}");
    assert!(c.app.overlay.is_none(), "no window opens in this thread");
    type_line(&mut c, "/review send");
    let refused = c.app.flash.clone().unwrap_or_default();
    assert!(refused.contains("no review of this thread"), "{refused}");
    c.app.input.take();
    let store = ThreadStore::new(&root);
    assert_eq!(store.load(&second).unwrap().1.pending_context(), None);

    // The first thread still has it.
    c.open_thread(&first).unwrap();
    type_line(&mut c, "/review send");
    let (_, thread, _) = store.load(&first).unwrap();
    assert!(thread.pending_context().unwrap().contains("Again"));
}

#[tokio::test(flavor = "multi_thread")]
async fn bisect_fills_answers_splits_and_submits_the_scope_queue() {
    let root = repo();
    let items = json!({
        "assistantReply": "Two steps.",
        "items": [
            { "title": "Name", "prompt": "Pick a name", "options": ["keep", "rename"], "targetFiles": ["a/.connor.jsonc"] },
            { "title": "Tests", "prompt": "Add tests?", "options": ["yes", "no"], "targetFiles": ["a/.connor.jsonc"] }
        ]
    });
    let subitems = json!({ "subitems": [
        { "title": "Unit", "prompt": "Unit tests", "options": ["yes"] },
        { "title": "E2E", "prompt": "End to end", "options": ["later"] }
    ]});
    let mut c = controller(&root, vec![reply(&items), reply(&subitems)]);
    type_line(&mut c, "/new");

    type_line(&mut c, "/bisect");
    wait_for(&mut c, PickKind::Queue, |_| true).await.unwrap();
    let text = overlay_text(&c);
    assert!(text.contains("a: 2 item(s), 0 answered"), "{text}");
    assert!(text.contains("#1 [ ] 1. Name"), "{text}");
    assert!(text.contains("1) keep  2) rename"), "{text}");

    // Enter asks for the answer of the selected (first) item; 2 is its second option.
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Char('2'));
    assert!(overlay_text(&c).contains("answer: rename"));

    // An own answer is asked for in place; Esc goes back to the queue.
    press(&mut c, KeyCode::Enter);
    c.choose("Write another answer").unwrap();
    assert!(c.app.sheet.is_some() && c.app.overlay.is_none());
    press(&mut c, KeyCode::Esc);
    assert!(c.app.sheet.is_none() && overlay_text(&c).contains("#1"));
    press(&mut c, KeyCode::Enter);
    c.choose("Write another answer").unwrap();
    type_line(&mut c, "call it x");
    assert!(c.app.sheet.is_none());
    assert!(overlay_text(&c).contains("answer: call it x"));
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Char('2'));

    // A free answer by number (the overlay closes for typing).
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/bisect answer 2 yes, unit only");
    assert!(overlay_text(&c).contains("answer: yes, unit only"));

    // An item splits with the model.
    press(&mut c, KeyCode::Enter);
    c.choose("Split it").unwrap();
    wait_for(&mut c, PickKind::Queue, |c| {
        overlay_text(c).contains("3 item(s)")
    })
    .await
    .unwrap();
    let text = overlay_text(&c);
    assert!(text.contains("#2 [ ] Unit"), "{text}");
    assert!(text.contains("#3 [ ] E2E"), "{text}");

    for _ in 0..9 {
        press(&mut c, KeyCode::Down);
    }
    press(&mut c, KeyCode::Enter);
    assert!(
        notices(&c).iter().any(|n| n.contains("submit waits")
            && n.contains("+ unverified \"1. Name: rename\" reason \"proposed by model\"")),
        "{:?}",
        notices(&c)
    );
    assert!(overlay_text(&c).contains("Submit, and add 1 statement(s) to `a/.connor.md`"));
    assert!(!root.join("a/.connor.md").exists(), "nothing written yet");
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/bisect submit accept");
    assert!(
        notices(&c).iter().any(|n| n.contains("batch submitted")),
        "{:?}",
        notices(&c)
    );
    let spec = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert!(
        spec.contains("unverified \"1. Name: rename\" reason \"proposed by model\""),
        "{spec}"
    );
    let id = c.app.status.thread_id.clone().unwrap();
    let saved = QueueStore::new(&root).load(&id).unwrap();
    assert_eq!(saved.items().len(), 3);
    let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
    let note = thread.pending_context().unwrap();
    assert!(
        note.contains("1. Name: rename"),
        "the answers reach the thread: {note}"
    );

    // Reopening shows the saved queue without asking the model again.
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/bisect");
    assert!(overlay_text(&c).contains("[locked] 1. Name"));
}

/// A thread whose queue has two answered items and a submit that waits for a yes to their
/// statements.
async fn paused_submit(root: &Path) -> Controller {
    let items = json!({
        "assistantReply": "Two steps.",
        "items": [
            { "title": "Name", "prompt": "Pick a name", "options": ["keep", "rename"], "targetFiles": ["a/.connor.jsonc"] },
            { "title": "Tests", "prompt": "Add tests?", "options": ["yes", "no"], "targetFiles": ["a/.connor.jsonc"] }
        ]
    });
    let mut c = controller(root, vec![reply(&items), reply(&items)]);
    type_line(&mut c, "/new");
    type_line(&mut c, "/bisect");
    wait_for(&mut c, PickKind::Queue, |_| true).await.unwrap();
    for line in [
        "/bisect answer 1 rename",
        "/bisect answer 2 yes",
        "/bisect submit",
    ] {
        press(&mut c, KeyCode::Esc);
        type_line(&mut c, line);
    }
    assert!(overlay_text(&c).contains("Submit, and add 2 statement(s)"));
    c
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_answer_starts_the_submit_over() {
    let root = repo();
    let mut c = paused_submit(&root).await;
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/bisect answer 1 keep");
    let text = overlay_text(&c);
    assert!(text.contains("Submit the answers"), "{text}");
    assert!(!text.contains("Submit, and add"), "{text}");
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/bisect submit accept");
    let refused = c.app.flash.clone().unwrap_or_default();
    assert!(refused.contains("no statements wait"), "{refused}");
    c.app.input.take();
    // The new statements are shown, and then written.
    type_line(&mut c, "/bisect submit");
    assert!(overlay_text(&c).contains("1. Name: keep"));
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/bisect submit accept");
    let spec = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert!(
        spec.contains("1. Name: keep") && spec.contains("2. Tests: yes"),
        "{spec}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_submit_stays_with_its_thread() {
    let root = repo();
    let mut c = paused_submit(&root).await;
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/new");
    type_line(&mut c, "/bisect submit accept");
    let refused = c.app.flash.clone().unwrap_or_default();
    assert!(refused.contains("no statements wait"), "{refused}");
    c.app.input.take();
    type_line(&mut c, "/bisect answer 1 keep");
    let refused = c.app.flash.clone().unwrap_or_default();
    assert!(refused.contains("no review queue is open"), "{refused}");
    c.app.input.take();
    type_line(&mut c, "/bisect");
    wait_for(&mut c, PickKind::Queue, |_| true).await.unwrap();
    let text = overlay_text(&c);
    assert!(text.contains("0 answered"), "{text}");
    assert!(!text.contains("Your answers would add"), "{text}");
    assert!(!root.join("a/.connor.md").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_without_a_thread_reads_the_main_checkout_and_goes_to_the_next_thread() {
    let root = repo();
    std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
    let findings = json!({ "findings": [
        { "file": "a/f.txt", "line": 2, "severity": "low", "title": "Typo", "detail": "two?" }
    ]});
    let mut c = controller(&root, vec![reply(&findings)]);
    type_line(&mut c, "/review HEAD");
    wait_for(&mut c, PickKind::ReviewFindings, |_| true)
        .await
        .unwrap();
    assert!(overlay_text(&c).contains("Typo"), "{}", overlay_text(&c));
    assert!(c.open.is_none());
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/new");
    assert!(c.last_review().is_some());
}
