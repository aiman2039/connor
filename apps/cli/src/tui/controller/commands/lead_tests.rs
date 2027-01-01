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

/// Opens the menu of thread `id` in the thread list.
fn thread_menu(c: &mut Controller, id: &str) {
    let rows = c.app.thread_rows();
    c.app.thread_cursor = crate::tui::sheet::SheetHelpers::position(&rows, id).unwrap();
    press(c, KeyCode::Char('/'));
}

fn open_id(c: &Controller) -> String {
    c.open.as_ref().unwrap().header.id.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_in_the_terminal_runs_its_child_here_and_the_list_answers_the_child() {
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
    type_line(&mut c, "/new split the work");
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

    // The list shows the child below its lead, with its request.
    type_line(&mut c, "/fleet");
    let row = c.app.threads.iter().find(|r| r.id == kid).unwrap();
    assert_eq!((row.depth, row.waits), (1, true), "{row:?}");
    assert_eq!(row.reason, "Wants to edit c/x.txt");

    // Its menu answers it here; the child goes on in the background, and the lead stays
    // the open thread.
    thread_menu(&mut c, &kid);
    c.choose("Allow it once").unwrap();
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
    type_line(&mut c, "/new");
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
    // The menu asks first, and Enter there keeps the child working.
    thread_menu(&mut c, &lead);
    c.choose("Stop the threads it started").unwrap();
    let asked = c.app.choice.as_ref().unwrap();
    assert_eq!(asked.title, "Stop 1 thread this lead started?");
    press(&mut c, KeyCode::Enter);
    assert!(c.threads.is_running(&kid) && c.app.choice.is_none());
    thread_menu(&mut c, &lead);
    c.choose("Stop the threads it started").unwrap();
    c.choose("Stop them").unwrap();
    let stopped = c.app.flash.clone().unwrap_or_default();
    assert!(stopped.starts_with("Stopping 1 thread"), "{stopped}");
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
async fn a_worker_shows_what_it_does_and_reads_a_message_from_its_row() {
    let root = repo(Some(HOLD_HOOK));
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "read b/f.txt"),
                          tool_use("w1", "wait_threads", json!({ "until": "all" }))],
              "stop": "tool_use" },
            { "content": [tool_use("c1", "read_file", json!({ "path": "b/f.txt" }))],
              "stop": "tool_use" },
            { "content": [{ "type": "text", "text": "read it, and noted" }], "stop": "end_turn" },
            { "content": [{ "type": "text", "text": "all done" }], "stop": "end_turn" },
        ]),
    );
    type_line(&mut c, "/new");
    let lead = open_id(&c);
    type_line(&mut c, "go");
    until(&mut c, "the child works in its hook", |_| {
        root.join("started").exists()
    })
    .await;
    let kid = children(&root, &lead).remove(0);

    // The choice is on the worker; its row says what it does now.
    type_line(&mut c, "/fleet");
    assert_eq!(c.app.selected_thread().as_ref(), Some(&kid));
    c.drain();
    assert_eq!(c.app.doing[&kid].text, "Reading b/f.txt");
    // Enter does not try to open a run that is held here. It shows the menu, where the
    // first option changes nothing yet.
    press(&mut c, KeyCode::Enter);
    let menu = c.app.choice.as_ref().unwrap();
    let labels: Vec<_> = menu.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(
        labels,
        ["Send it a message", "Stop it", "Hide it from the list"]
    );
    press(&mut c, KeyCode::Enter);
    // It asks in place, over the list; Esc changes nothing.
    let title = |c: &Controller| c.app.sheet.as_ref().map(|s| s.title.clone());
    assert_eq!(title(&c).as_deref(), Some("Message to b"));
    assert_eq!(c.app.input.text(), "");
    press(&mut c, KeyCode::Esc);
    assert_eq!(title(&c), None);
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Enter);
    type_line(&mut c, "note the size");
    let flash = c.app.flash.clone().unwrap_or_default();
    assert_eq!(flash, "Sent to b: it reads it after its step");
    assert_eq!(c.app.shown(), crate::tui::keys::View::Threads);

    std::fs::write(root.join("release"), "").unwrap();
    settle(&mut c).await;
    until(&mut c, "the child run ended", |c| {
        !c.threads.is_running(&kid)
    })
    .await;
    // The same turn read it, after the step.
    let (_, child, _) = ThreadStore::new(&root).load(&kid).unwrap();
    let texts: Vec<String> = child
        .messages
        .iter()
        .flat_map(|m| m.content.iter().map(move |b| (m.role, b)))
        .filter_map(|(role, block)| match block {
            ContentBlock::Text { text } => Some(format!("{role:?} {text}")),
            _ => None,
        })
        .collect();
    let at = |what: &str| texts.iter().position(|t| t.contains(what));
    assert!(at("note the size").is_some(), "{texts:?}");
    assert!(at("note the size") < at("read it, and noted"), "{texts:?}");

    // Its end shows with its reply; a message now starts a run.
    c.refresh_threads();
    let row = c.app.threads.iter().find(|r| r.id == kid).cloned().unwrap();
    let worker = c.app.swarm_row(&row).unwrap().worker().cloned().unwrap();
    assert_eq!(worker.state.name(), "done");
    assert_eq!(worker.doing.text, "read it, and noted");
    assert_eq!(worker.reads(), "it starts a run");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_worker_is_stopped_from_its_row_after_a_question() {
    let root = repo(Some(HOLD_HOOK));
    let mut c = controller(
        &root,
        json!([
            { "content": [spawn("s1", "b", "read b/f.txt"),
                          tool_use("w1", "wait_threads", json!({ "until": "all" }))],
              "stop": "tool_use" },
            { "content": [tool_use("c1", "read_file", json!({ "path": "b/f.txt" }))],
              "stop": "tool_use" },
            { "content": [{ "type": "text", "text": "it stopped" }], "stop": "end_turn" },
        ]),
    );
    type_line(&mut c, "/new");
    let lead = open_id(&c);
    type_line(&mut c, "go");
    until(&mut c, "the child works in its hook", |_| {
        root.join("started").exists()
    })
    .await;
    let kid = children(&root, &lead).remove(0);
    type_line(&mut c, "/fleet");
    thread_menu(&mut c, &kid);
    c.choose("Stop it").unwrap();
    press(&mut c, KeyCode::Enter);
    assert!(
        c.app.choice.is_none() && c.app.flash.is_none(),
        "it works on"
    );
    thread_menu(&mut c, &kid);
    c.choose("Stop it").unwrap();
    c.choose("Stop it").unwrap();
    std::fs::write(root.join("release"), "").unwrap();
    settle(&mut c).await;
    c.refresh_threads();
    let row = c.app.threads.iter().find(|r| r.id == kid).unwrap();
    let worker = row.swarm.as_ref().unwrap().worker().unwrap();
    assert_eq!(worker.state.name(), "stopped");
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
    type_line(&mut c, "/new");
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
    thread_menu(&mut c, &lead);
    c.choose("Stop it and the threads it started").unwrap();
    let asked = c.app.choice.as_ref().unwrap();
    assert_eq!(asked.title, "Stop this lead and 1 thread it started?");
    c.choose("Stop them").unwrap();
    let stopped = c.app.flash.clone().unwrap_or_default();
    assert!(
        stopped.starts_with("Stopping the lead and 1 thread"),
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
    type_line(&mut c, "/new");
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
async fn an_interrupted_wait_makes_no_model_call_until_the_user_resumes_it() {
    let root = repo(None);
    interrupted_lead(&root);
    let mut c = controller(
        &root,
        json!([{ "content": [{ "type": "text", "text": "resumed" }], "stop": "end_turn" }]),
    );
    type_line(&mut c, "/fleet");
    let row = &c.app.threads[0];
    assert_eq!((row.id.as_str(), row.waits), ("lead", true));
    assert!(!c.app.status.running, "nothing runs by itself");
    thread_menu(&mut c, "lead");
    c.choose("Go on waiting").unwrap();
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
    type_line(&mut c, "/new");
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
    until(&mut c, "the child saved and the terminal may end", |c| {
        c.ended().is_some()
    })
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
    // Every root thread is a lead (#657).
    type_line(&mut c, "/new");
    let lead = open_id(&c);
    c.set_wake(&lead, true).unwrap();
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

    // The lead's menu shows the switch and turns it off.
    type_line(&mut c, "/fleet");
    thread_menu(&mut c, &lead);
    let options = &c.app.choice.as_ref().unwrap().options;
    let wake = options.iter().find(|o| o.label.starts_with("Continue it"));
    assert_eq!(wake.unwrap().detail, "on");
    c.choose("Continue it").unwrap();
    let saved = ThreadStore::new(&root).header(&lead).unwrap();
    assert!(!saved.wake_on_child_done);
    assert!(!c.open.as_ref().unwrap().header.wake_on_child_done);
}

/// Starts `text` as a new fleet, from the first row of the list.
fn write_fleet(c: &mut Controller, text: &str) {
    c.run_line("fleet").unwrap();
    c.app.thread_cursor = 0;
    press(c, KeyCode::Enter);
    let mut request = c.take_edit().unwrap();
    request.text = text.to_string();
    assert_eq!(c.finish_edit(&request, Ok(text.to_string())), None);
    c.ask_fleet();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_fleet_starts_only_after_the_user_confirms_and_in_order() {
    let dir = repo(None);
    let say = |text: &str| json!([{ "type": "text", "text": text }]);
    let mut c = controller(
        &dir,
        json!([{ "content": say("b is ready"), "stop": "end_turn" }, { "content": say("c is ready"), "stop": "end_turn" }]),
    );
    write_fleet(
        &mut c,
        "# Goal\nShip it\n\n## Worker 1\ncomponent: b\ntask: Do b\n\n## Worker 2\ncomponent: c\nafter: 1\ntask: Do c\n",
    );
    assert!(ThreadStore::new(&dir).summaries().unwrap().is_empty());
    let panel = c.app.choice.clone().unwrap();
    assert_eq!(panel.title, "Start this fleet?");
    assert_eq!(panel.options[0].label, "Start 2 workers");
    c.run_act(panel.options[0].act.clone()).unwrap();
    c.app.choice = None;
    let lead = c.open.as_ref().unwrap().header.id.clone();
    until(&mut c, "both workers are done", |c| {
        let done = |r: &&connor_backend::agent::ThreadSummary| {
            r.header.origin.is_spawned() && r.ended == Some(connor_backend::agent::RunOutcome::Done)
        };
        c.store.summaries().unwrap().iter().filter(done).count() == 2
    })
    .await;
    let mut rows = ThreadStore::new(&dir).summaries().unwrap();
    rows.retain(|r| r.header.origin.parent() == Some(lead.as_str()));
    rows.sort_by_key(|r| r.header.created_ms);
    let said: Vec<_> = rows
        .iter()
        .map(|r| (r.scope.clone(), r.last_reply.clone()))
        .collect();
    let pair = |a: &str, b: &str| (Some(a.to_string()), Some(b.to_string()));
    assert_eq!(said, [pair("b", "b is ready"), pair("c", "c is ready")]);
    assert!(!c.fleet_paused(&lead), "nothing is left to start");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_waits_for_a_deleted_one_starts_or_ends_by_the_users_choice() {
    let dir = repo(None);
    let turns = json!([{ "content": [{ "type": "text", "text": "ready" }], "stop": "end_turn" }]);
    let mut c = controller(&dir, turns);
    c.new_thread(Some("Ship it")).unwrap();
    let lead = c.open.as_ref().unwrap().header.id.clone();
    let text = "# Goal\nShip it\n\n## Worker 1\ncomponent: b\ntask: Do b\n\n## Worker 2\ncomponent: c\nafter: 1\ntask: Do c\n";
    let mut plan = connor_backend::agent::FleetPlan::parse(text).unwrap();
    plan.mark_started(1);
    let menu = |c: &mut Controller| {
        plan.save(&c.store, &lead).unwrap();
        c.refresh_threads();
        c.show_view(crate::tui::keys::View::Threads);
        c.app.select_thread(&lead);
        c.thread_menu();
        let menu = c.app.choice.take().unwrap();
        assert!(
            menu.body
                .iter()
                .any(|line| format!("{line:?}").contains("was deleted")),
            "{:?}",
            menu.body
        );
        menu
    };
    let act = |menu: &crate::tui::panel::Panel, label: &str| {
        let option = menu.options.iter().find(|o| o.label.starts_with(label));
        option.unwrap().act.clone()
    };
    let cancel = menu(&mut c);
    c.run_act(act(&cancel, "Cancel what waits")).unwrap();
    assert!(!c.fleet_paused(&lead) && !c.fleet_stuck(&lead));
    assert!(children(&dir, &lead).is_empty());

    let start = menu(&mut c);
    c.run_act(act(&start, "Start what waits")).unwrap();
    until(&mut c, "worker 2 is there", |c| {
        !c.fleet.busy() && c.threads.running() == 0 && !children(&c.root, &lead).is_empty()
    })
    .await;
    assert!(!c.fleet_stuck(&lead));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_goal_alone_gets_workers_from_the_model_and_starts_nothing() {
    let dir = repo(None);
    let draft = json!({ "workers": [{ "component": "b", "task": "Do b" }] }).to_string();
    let mut c = controller(
        &dir,
        json!([{ "content": [{ "type": "text", "text": draft }], "stop": "end_turn" }]),
    );
    write_fleet(&mut c, "# Goal\nShip it\n");
    let panel = c.app.choice.take().unwrap();
    assert_eq!(panel.title, "Draft the workers?");
    c.run_act(panel.options[0].act.clone()).unwrap();
    until(&mut c, "the draft is there", |c| !c.fleet.busy()).await;
    let request = c.take_edit().unwrap();
    assert!(
        request.text.contains("component: b\ntask: Do b"),
        "{}",
        request.text
    );
    assert!(ThreadStore::new(&dir).summaries().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_restart_the_workers_that_wait_start_only_when_the_user_says_so() {
    let dir = repo(None);
    let turns = json!([{ "content": [{ "type": "text", "text": "ready" }], "stop": "end_turn" }]);
    let mut c = controller(&dir, turns);
    c.new_thread(Some("Ship it")).unwrap();
    let lead = c.open.as_ref().unwrap().header.id.clone();
    let text = "# Goal\nShip it\n\n## Worker 1\ncomponent: b\ntask: Do b\n";
    let plan = connor_backend::agent::FleetPlan::parse(text).unwrap();
    plan.save(&c.store, &lead).unwrap();
    c.refresh_threads();
    c.advance_fleets();
    assert!(!c.fleet.busy());
    assert!(children(&dir, &lead).is_empty());
    c.show_view(crate::tui::keys::View::Threads);
    c.app.select_thread(&lead);
    c.thread_menu();
    let menu = c.app.choice.take().unwrap();
    let start = menu
        .options
        .iter()
        .find(|o| o.label == "Start the workers that wait");
    c.run_act(start.unwrap().act.clone()).unwrap();
    until(&mut c, "the worker is there", |c| {
        !c.fleet.busy() && c.threads.running() == 0 && !children(&c.root, &lead).is_empty()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lead_waits_for_the_user_after_ten_wakes_in_a_row() {
    use connor_backend::agent::{MAX_WAKES, NewQueued, QueuedFrom, ThreadQueue};
    let root = repo(None);
    let text = |t: &str| json!({ "content": [{ "type": "text", "text": t }], "stop": "end_turn" });
    let mut c = controller(
        &root,
        json!([text("first"), text("yours"), text("the note")]),
    );
    type_line(&mut c, "/new");
    type_line(&mut c, "go");
    settle(&mut c).await;
    let lead = open_id(&c);
    c.set_wake(&lead, true).unwrap();
    let store = ThreadStore::new(&root);
    let wake = || NewQueued::new("[wake on child done]\n- a child ended", QueuedFrom::Wake);
    for _ in 0..MAX_WAKES {
        let open = c.open.as_mut().unwrap();
        let thread = open.run.thread_mut().unwrap();
        ThreadQueue::open(&store).push(&lead, wake()).unwrap();
        ThreadQueue::open(&store).start_first(thread).unwrap();
        // Its run is over and saved.
        open.saved = store.save(thread, open.saved).unwrap();
        ThreadQueue::open(&store).settle(thread).unwrap();
    }
    ThreadQueue::open(&store).push(&lead, wake()).unwrap();
    c.wake_lead(&lead);
    assert!(!c.app.status.running);
    assert_eq!(c.app.queue.len(), 1, "the note is kept");
    assert_eq!(user_texts(&root, &lead), ["go"]);

    // The user's message runs, and then the kept note.
    type_line(&mut c, "go on");
    until(&mut c, "the note started", |c| {
        !c.app.status.running && user_texts(&root, &lead).len() == 3
    })
    .await;
    assert!(c.app.queue.is_empty());
}
