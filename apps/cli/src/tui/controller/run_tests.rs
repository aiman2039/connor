//! Runs that do not start or do not end as they should: a refused answer, a panic in the
//! run's task, and a quit. Scripted model, no terminal.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::{NewQueued, QueuedFrom, ThreadQueue, ThreadStore};
use connor_backend::llm::{ModelClient, ModelSettings, OneShotClient, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use super::run_state::Quit;
use super::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::TuiCommand;
use crate::tui::keys::KeyMap;

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-runs");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    dir.canonical()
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
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(turns))),
        max_steps: 10,
        compact_at_tokens: 0,
    })
}

fn reply(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "stop": "end_turn" })
}

fn press(c: &mut Controller, code: KeyCode) {
    let event = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = KeyMap::action(c.app.key_context(), event) {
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
async fn a_refusal_that_fails_queues_nothing_and_keeps_the_message() {
    let root = repo();
    let write = json!({ "type": "tool_use", "id": "c1", "name": "write_file",
                        "input": { "path": "b/x.txt", "content": "hi" } });
    let turn = json!({ "content": [write], "stop": "tool_use" });
    let mut c = controller(&root, json!([turn]));
    type_line(&mut c, "write it");
    settle(&mut c).await;
    // The provider's key is gone, so the thread cannot go on.
    c.open.as_mut().unwrap().client = Err("no key".to_string());
    press(&mut c, KeyCode::Char('4'));
    assert!(c.app.telling());
    type_line(&mut c, "use a/y.txt");
    for _ in 0..2 {
        assert!(c.app.telling(), "the request still waits for the message");
        assert_eq!(c.app.input.text(), "use a/y.txt");
        assert!(c.app.queue.is_empty());
        press(&mut c, KeyCode::Enter);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panic_in_a_run_gives_the_thread_back() {
    let root = repo();
    let mut c = controller(&root, json!([reply("one"), reply("two")]));
    type_line(&mut c, "first");
    settle(&mut c).await;
    type_line(&mut c, "second");
    settle(&mut c).await;
    // `/compact` asks this client, whose task panics.
    let client = OneShotClient::new(
        "broken",
        Arc::new(|_| {
            "no number".parse::<u8>().unwrap();
            Box::pin(async { Ok(String::new()) })
        }),
    );
    let client = ModelClient::OneShot(client);
    let open = c.open.as_mut().unwrap();
    let good = std::mem::replace(&mut open.client, Ok(Arc::new(client)));
    type_line(&mut c, "/compact now");
    assert!(c.app.status.running);
    let ended = tokio::time::timeout(std::time::Duration::from_secs(20), settle(&mut c)).await;
    assert!(ended.is_ok(), "the run ends");
    let said = format!("{:?}", c.app.transcript.entries);
    assert!(said.contains("a fault in Connor"), "{said}");
    // The thread is whole, and works again.
    let open = c.open.as_mut().unwrap();
    assert_eq!(open.run.thread().unwrap().messages.len(), 4);
    open.client = good;
    type_line(&mut c, "/rename still here");
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quit_starts_no_wake_run_and_no_message() {
    let root = repo();
    let mut c = controller(&root, json!([reply("woke")]));
    type_line(&mut c, "/new");
    let id = c.app.status.thread_id.clone().unwrap();
    c.set_wake(&id, true).unwrap();
    let store = ThreadStore::new(&root);
    ThreadQueue::open(&store)
        .push(&id, NewQueued::new("- a child ended", QueuedFrom::Wake))
        .unwrap();
    c.quit();
    c.set_wake(&id, true).unwrap();
    assert!(!c.app.status.running, "no wake run while quitting");
    assert!(c.send("hello".to_string()).is_err());
    assert_eq!(ThreadQueue::open(&store).items(&id).unwrap().len(), 1);
    // The same wake starts a run when the user did not quit.
    c.quit = Quit::No;
    c.set_wake(&id, true).unwrap();
    assert!(c.app.status.running);
    settle(&mut c).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_keeps_the_queue_and_says_how_to_go_on() {
    let root = repo();
    // No scripted reply is left, so each model call fails.
    let mut c = controller(&root, json!([]));
    type_line(&mut c, "first");
    type_line(&mut c, "second");
    type_line(&mut c, "third");
    settle(&mut c).await;
    let texts: Vec<_> = c.app.queue.iter().map(|q| q.text.as_str()).collect();
    assert_eq!(texts, ["second", "third"]);
    let said = format!("{:?}", c.app.transcript.entries);
    assert_eq!(said.matches("no responses left").count(), 1, "{said}");
    assert!(
        said.contains("2 queued message(s) kept after the error"),
        "{said}"
    );
    assert!(said.contains("/queue send"), "{said}");

    // The cause is repaired: the queue goes on.
    let turns = serde_json::from_value(json!([reply("two"), reply("three")])).unwrap();
    c.open.as_mut().unwrap().client = Ok(Arc::new(TuiCommand::scripted(turns)));
    type_line(&mut c, "/queue send");
    settle(&mut c).await;
    assert!(c.app.queue.is_empty());
    let said = format!("{:?}", c.app.transcript.entries);
    assert!(said.contains("two") && said.contains("three"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_block_starts_the_next_queued_message() {
    let root = repo();
    let hook = r#"case "$(cat)" in *secret*) echo no >&2; exit 2;; esac"#;
    let meta = json!({ "title": "A", "oneLiner": "a", "hooks": [
        { "event": "user_prompt_submit", "command": ["sh", "-c", hook] } ] });
    std::fs::write(root.join("a/.connor.jsonc"), meta.to_string()).unwrap();
    let mut c = controller(&root, json!([reply("went on")]));
    type_line(&mut c, "my secret");
    type_line(&mut c, "go on");
    settle(&mut c).await;
    assert!(c.app.queue.is_empty());
    let said = format!("{:?}", c.app.transcript.entries);
    assert!(said.contains("stopped: no"), "{said}");
    assert!(said.contains("went on"), "{said}");
}
