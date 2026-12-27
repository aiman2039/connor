//! Lead threads hosted by `connor tui` (#657) through the controller: a scripted model,
//! no terminal. The children run in this process.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use connor_backend::agent::{
    AgentThread, ParkedWait, ThreadHeader, ThreadOrigin, ThreadRunStatus, ThreadStore,
};
use connor_backend::llm::{ContentBlock, Message, ModelSettings, Provider, Role};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use super::FLEET_TITLE;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::{ScriptedTurn, TuiCommand};

/// A repo with the components `b` and `c`; `hook` (a shell script) runs before each
/// `read_file` call.
fn repo(hook: Option<&str>) -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-lead");
    for component in ["b", "c"] {
        std::fs::create_dir_all(dir.join(component)).unwrap();
        std::fs::write(
            dir.join(component).join(".connor.jsonc"),
            json!({ "title": component, "oneLiner": component }).to_string(),
        )
        .unwrap();
    }
    std::fs::write(dir.join("b/f.txt"), "hello\n").unwrap();
    let dir = dir.canonical();
    let mut meta = json!({ "title": "R", "oneLiner": "r", "hooks": [] });
    if let Some(script) = hook {
        std::fs::write(dir.join("hook.sh"), script).unwrap();
        meta["hooks"] = json!([{
            "event": "pre_tool",
            "command": ["sh", dir.join("hook.sh").display().to_string()],
            "tools": ["read_file"],
        }]);
    }
    std::fs::write(dir.join(".connor.jsonc"), meta.to_string()).unwrap();
    dir
}

fn controller(root: &Path, turns: Value) -> Controller {
    let turns: Vec<ScriptedTurn> = serde_json::from_value(turns).unwrap();
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: ".".into(),
            goal: "lead the work".into(),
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

/// Waits (at most 10 s) until `done` holds; the controller takes its messages meanwhile.
async fn until(c: &mut Controller, what: &str, done: impl Fn(&Controller) -> bool) {
    let mut held = false;
    for _ in 0..200 {
        c.drain();
        held = done(c);
        if held {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(held, "timed out waiting until {what}");
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({ "type": "tool_use", "id": id, "name": name, "input": input })
}

fn spawn(id: &str, component: &str, prompt: &str) -> Value {
    tool_use(
        id,
        "spawn_thread",
        json!({ "component": component, "goal": format!("work on {component}"), "prompt": prompt }),
    )
}

/// The tool results of a saved thread, in order: (text, is_error).
fn results(root: &Path, id: &str) -> Vec<(String, bool)> {
    let (_, thread, _) = ThreadStore::new(root).load(id).unwrap();
    thread
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::ToolResult {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect()
}

/// The children `lead` started.
fn children(root: &Path, lead: &str) -> Vec<String> {
    ThreadStore::new(root)
        .summaries()
        .unwrap()
        .into_iter()
        .filter(|r| r.header.origin.is_spawned() && r.header.origin.parent() == Some(lead))
        .map(|r| r.header.id)
        .collect()
}

fn open_id(c: &Controller) -> String {
    c.open.as_ref().unwrap().header.id.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_in_the_terminal_runs_its_child_here_and_fleet_approves_the_child() {
    let root = repo(None);
    let mut c = controller(
        &root,
        json!([
            // The lead starts a child on `b` and waits for it, in one step.
            { "content": [spawn("s1", "b", "write c/x.txt"),
                          tool_use("w1", "wait_threads", json!({ "until": "all" }))],
              "stop": "tool_use" },
            // The child writes outside its scope: it waits for the user.
            { "content": [tool_use("c1", "write_file", json!({ "path": "c/x.txt", "content": "hi" }))],
              "stop": "tool_use" },
            // The lead's wait ended (blocked counts as stopped).
            { "content": [{ "type": "text", "text": "the child waits for you" }], "stop": "end_turn" },
            // The child, after the user's approval from Fleet.
            { "content": [{ "type": "text", "text": "wrote it" }], "stop": "end_turn" },
        ]),
    );
    type_line(&mut c, "/orchestrate split the work");
    let lead = open_id(&c);
    assert!(c.open.as_ref().unwrap().header.orchestrate, "a lead");
    type_line(&mut c, "go");
    settle(&mut c).await;

    let kids = children(&root, &lead);
    assert_eq!(kids.len(), 1, "one child");
    let kid = kids[0].clone();
    let lead_results = results(&root, &lead);
    assert!(
        lead_results[0].0.starts_with("started thread"),
        "{lead_results:?}"
    );
    assert!(
        lead_results[1].0.starts_with("wait ended"),
        "{lead_results:?}"
    );
    assert!(lead_results[1].0.contains("blocked"), "{lead_results:?}");
    until(&mut c, "the child run ended", |c| {
        !c.threads.is_running(&kid)
    })
    .await;

    // Fleet lists the child with its request.
    type_line(&mut c, "/fleet");
    let view = c.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, FLEET_TITLE);
    let text = view.lines.join("\n");
    assert!(text.contains("waits: Wants to edit c/x.txt"), "{text}");
    let picker = view.picker.as_ref().unwrap();
    let ids: Vec<&str> = picker.items.iter().map(|i| i.id.as_str()).collect();
    // The lead is open and seen (idle), so the child is listed on its own.
    assert_eq!(ids, [kid.as_str()], "{text}");

    // `a` on the child answers it here; the child goes on in the background, and the
    // lead stays the open thread.
    press(&mut c, KeyCode::Char('a'));
    assert_eq!(open_id(&c), lead);
    until(&mut c, "the child wrote the file", |c| {
        root.join("c/x.txt").exists() && !c.threads.is_running(&kid)
    })
    .await;
    assert_eq!(std::fs::read_to_string(root.join("c/x.txt")).unwrap(), "hi");
    let (_, child, _) = ThreadStore::new(&root).load(&kid).unwrap();
    assert!(child.pending.is_none());
}

/// A `read_file` hook that holds the child's run (working) until the test writes
/// `release` (at most 10 s).
const HOLD_HOOK: &str =
    "touch started; i=0; while [ ! -f release ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done";

#[tokio::test(flavor = "multi_thread")]
async fn fleet_stop_children_stops_a_working_child_and_the_lead_runs_on() {
    let root = repo(Some(HOLD_HOOK));
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "read b/f.txt"),
                          tool_use("w1", "wait_threads", json!({ "until": "all" }))],
              "stop": "tool_use" },
            { "content": [tool_use("c1", "read_file", json!({ "path": "b/f.txt" }))],
              "stop": "tool_use" },
            { "content": [{ "type": "text", "text": "the child was stopped" }], "stop": "end_turn" },
        ]),
    );
    type_line(&mut c, "/orchestrate");
    let lead = open_id(&c);
    type_line(&mut c, "go");
    until(&mut c, "the child works in its hook", |_| {
        root.join("started").exists()
    })
    .await;
    let kid = children(&root, &lead).remove(0);
    assert!(c.threads.is_running(&kid));
    assert!(c.app.status.running, "the lead waits");

    type_line(&mut c, "/fleet");
    let view = c.app.overlay.as_ref().unwrap();
    let text = view.lines.join("\n");
    assert!(text.contains("working"), "{text}");
    let picker = view.picker.as_ref().unwrap();
    assert_eq!(picker.items[0].id, lead, "{text}");
    // The first `s` asks; the second stops.
    press(&mut c, KeyCode::Char('s'));
    let asked = c.app.flash.clone().unwrap_or_default();
    assert!(asked.starts_with("Stop 1 working thread(s)"), "{asked}");
    press(&mut c, KeyCode::Char('s'));
    let stopped = c.app.flash.clone().unwrap_or_default();
    assert!(stopped.starts_with("stopping 1 thread"), "{stopped}");
    std::fs::write(root.join("release"), "").unwrap();

    settle(&mut c).await;
    assert!(!c.threads.is_running(&kid));
    let lead_results = results(&root, &lead);
    assert!(
        lead_results[1].0.starts_with("wait ended"),
        "{lead_results:?}"
    );
    let row = ThreadStore::new(&root)
        .summaries()
        .unwrap()
        .into_iter()
        .find(|r| r.header.id == kid)
        .unwrap();
    assert_ne!(row.status, ThreadRunStatus::Working);
    assert_ne!(row.status, ThreadRunStatus::Blocked);
}

#[tokio::test(flavor = "multi_thread")]
async fn fleet_stop_lead_and_children_stops_both() {
    let root = repo(Some(HOLD_HOOK));
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "read b/f.txt"),
                          tool_use("w1", "wait_threads", json!({ "until": "all" }))],
              "stop": "tool_use" },
            { "content": [tool_use("c1", "read_file", json!({ "path": "b/f.txt" }))],
              "stop": "tool_use" },
        ]),
    );
    type_line(&mut c, "/orchestrate");
    let lead = open_id(&c);
    type_line(&mut c, "go");
    until(&mut c, "the child works in its hook", |_| {
        root.join("started").exists()
    })
    .await;
    let kid = children(&root, &lead).remove(0);
    assert!(c.threads.is_running(&kid));
    assert!(c.app.status.running, "the lead waits");

    type_line(&mut c, "/fleet");
    let picker = c.app.overlay.as_ref().unwrap().picker.as_ref().unwrap();
    assert_eq!(picker.items[0].id, lead);
    // The first `S` asks; the second stops the lead and its child.
    press(&mut c, KeyCode::Char('S'));
    let asked = c.app.flash.clone().unwrap_or_default();
    assert!(
        asked.starts_with("Stop the lead and its 1 working thread(s)?"),
        "{asked}"
    );
    press(&mut c, KeyCode::Char('S'));
    let stopped = c.app.flash.clone().unwrap_or_default();
    assert!(
        stopped.starts_with("stopping the lead and 1 thread"),
        "{stopped}"
    );
    std::fs::write(root.join("release"), "").unwrap();

    settle(&mut c).await;
    until(&mut c, "the child run ended", |c| {
        !c.threads.is_running(&kid)
    })
    .await;
    assert!(!c.app.status.running, "the lead stopped");
    let lead_results = results(&root, &lead);
    assert!(lead_results[1].1, "{lead_results:?}");
    assert!(
        lead_results[1].0.contains("not finished"),
        "the wait ended by the cancel: {lead_results:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_mode_refuses_spawn_thread_in_the_terminal() {
    let root = repo(None);
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "do b")], "stop": "tool_use" },
            { "content": [{ "type": "text", "text": "planned" }], "stop": "end_turn" },
        ]),
    );
    type_line(&mut c, "/orchestrate");
    let lead = open_id(&c);
    type_line(&mut c, "/plan on");
    type_line(&mut c, "go");
    settle(&mut c).await;
    let lead_results = results(&root, &lead);
    assert!(lead_results[0].1, "{lead_results:?}");
    assert!(
        lead_results[0].0.contains("plan mode is on"),
        "{lead_results:?}"
    );
    assert!(children(&root, &lead).is_empty(), "no child");
}

/// A lead whose run stopped inside `wait_threads` `w1` on its child `kid` (the process
/// that ran it was killed), as a new terminal finds it.
fn interrupted_lead(root: &Path) {
    let store = ThreadStore::new(root);
    let header = |id: &str, origin: ThreadOrigin, orchestrate: bool| ThreadHeader {
        id: id.into(),
        goal: format!("goal {id}"),
        title: None,
        provider: "anthropic".into(),
        model: "m".into(),
        effort: None,
        created_ms: 1,
        origin,
        worktree: None,
        archived: false,
        orchestrate,
        wake_on_child_done: false,
        prompted_by_call: None,
    };
    let mut kid = AgentThread::new("kid".into(), "b".into(), "goal kid".into());
    kid.messages = vec![Message {
        role: Role::Assistant,
        content: vec![ContentBlock::Text {
            text: "kid done".into(),
        }],
        raw: None,
    }];
    store
        .create(
            &header(
                "kid",
                ThreadOrigin::Spawned {
                    parent: "lead".into(),
                    call: "s1".into(),
                },
                false,
            ),
            &kid,
        )
        .unwrap();
    let mut lead = AgentThread::new("lead".into(), ".".into(), "goal lead".into());
    lead.messages = vec![
        Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: "go".into() }],
            raw: None,
        },
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "w1".into(),
                name: "wait_threads".into(),
                input: json!({ "ids": ["kid"] }),
            }],
            raw: None,
        },
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    lead.parked_wait = Some(ParkedWait {
        call_id: "w1".into(),
        ids: vec!["kid".into()],
        all: false,
        started_ms: now - 1_000,
        deadline_ms: now + 60_000,
        timeout_secs: 600,
    });
    store
        .create(&header("lead", ThreadOrigin::Root, true), &lead)
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_wait_makes_no_model_call_until_the_user_resumes_it_in_fleet() {
    let root = repo(None);
    interrupted_lead(&root);
    let mut c = controller(
        &root,
        json!([{ "content": [{ "type": "text", "text": "resumed" }], "stop": "end_turn" }]),
    );
    type_line(&mut c, "/fleet");
    let view = c.app.overlay.as_ref().unwrap();
    let text = view.lines.join("\n");
    assert!(text.contains("interrupted wait — r resumes it"), "{text}");
    let picker = view.picker.as_ref().unwrap();
    let at = picker.items.iter().position(|i| i.id == "lead").unwrap();
    assert!(!c.app.status.running, "nothing runs by itself");
    for _ in 0..at {
        press(&mut c, KeyCode::Down);
    }
    press(&mut c, KeyCode::Char('r'));
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    assert_eq!(open_id(&c), "lead");
    settle(&mut c).await;
    let lead_results = results(&root, "lead");
    assert_eq!(lead_results.len(), 1, "{lead_results:?}");
    assert!(!lead_results[0].1, "{lead_results:?}");
    assert!(
        lead_results[0].0.starts_with("wait ended"),
        "{lead_results:?}"
    );
    let (_, lead, _) = ThreadStore::new(&root).load("lead").unwrap();
    assert!(lead.parked_wait.is_none());
    let last = lead.messages.last().unwrap();
    assert!(
        matches!(&last.content[..], [ContentBlock::Text { text }] if text == "resumed"),
        "{last:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_stops_the_children_and_waits_until_they_saved() {
    let root = repo(Some(HOLD_HOOK));
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "read b/f.txt"),
                          tool_use("w1", "wait_threads", json!({ "until": "all" }))],
              "stop": "tool_use" },
            { "content": [tool_use("c1", "read_file", json!({ "path": "b/f.txt" }))],
              "stop": "tool_use" },
        ]),
    );
    type_line(&mut c, "/orchestrate");
    let lead = open_id(&c);
    type_line(&mut c, "go");
    until(&mut c, "the child works in its hook", |_| {
        root.join("started").exists()
    })
    .await;
    let kid = children(&root, &lead).remove(0);
    type_line(&mut c, "/quit");
    settle(&mut c).await;
    // The cancel ends the child's hook too; `release` only bounds a slow stop.
    std::fs::write(root.join("release"), "").unwrap();
    until(
        &mut c,
        "the child saved and the terminal may end",
        Controller::done,
    )
    .await;
    assert!(!c.threads.is_running(&kid));
    // The child stopped before its next model call; nothing runs it again.
    let (_, child, _) = ThreadStore::new(&root).load(&kid).unwrap();
    assert!(child.pending.is_none());
    assert!(
        ThreadStore::new(&root).lock(&kid).is_ok(),
        "the child's lock ended"
    );
}

/// The user messages of a saved thread, in order.
fn user_texts(root: &Path, id: &str) -> Vec<String> {
    let (_, thread, _) = ThreadStore::new(root).load(id).unwrap();
    thread
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn wake_on_child_done_starts_the_open_lead_when_its_child_ends() {
    let root = repo(None);
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "read b/f.txt")], "stop": "tool_use" },
            // The lead's end and the child's reply, in either order.
            { "content": [{ "type": "text", "text": "started" }], "stop": "end_turn" },
            { "content": [{ "type": "text", "text": "done" }], "stop": "end_turn" },
            // The wake run.
            { "content": [{ "type": "text", "text": "the child is done" }], "stop": "end_turn" },
        ]),
    );
    type_line(&mut c, "/new");
    assert!(
        c.wake_command(Some("on"))
            .unwrap_err()
            .contains("not a lead"),
        "only a lead"
    );
    type_line(&mut c, "/orchestrate");
    let lead = open_id(&c);
    type_line(&mut c, "/wake on");
    assert!(c.open.as_ref().unwrap().header.wake_on_child_done);
    assert!(
        ThreadStore::new(&root)
            .header(&lead)
            .unwrap()
            .wake_on_child_done
    );
    type_line(&mut c, "go");
    settle(&mut c).await;
    until(&mut c, "the wake run ended", |c| {
        !c.app.status.running && user_texts(&root, &lead).len() == 2
    })
    .await;
    let texts = user_texts(&root, &lead);
    assert!(texts[1].starts_with("[wake on child done]"), "{texts:?}");
    assert!(texts[1].contains("): done"), "{texts:?}");
}
