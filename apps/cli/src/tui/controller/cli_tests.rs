//! Threads on a CLI instance (`cli:<id>`) through the controller, the bridge and the thread
//! host, with a fake ACP agent process. No real CLI, adapter, login or network.
//!
//! Each test runs its `_inner` half in a child process: the providers file and the keys
//! come from the environment, which a test may not change in its own process.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::Parser as _;
use connor_backend::agent::{
    Approval, CliStates, NewQueued, QueuedFrom, ThreadQueue, ThreadRunStatus, ThreadStore,
    ThreadSummary, TodoStatus, UsageReport,
};
use connor_backend::llm::{
    CatalogCache, CliQuotas, DefaultProvider, ModelSettings, PriceTable, Provider,
};
use connor_backend::queue::QueueStore;
use connor_backend::scope::TestRepo;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

use super::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::transcript::Entry;
use crate::tui::{TuiArgs, TuiCommand};
use fake_acp::{SCENARIO_ENV, TestChild};

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions and fixtures may panic"
)]
#[path = "../../../../backend/tests/it/cases/fake_acp.rs"]
mod fake_acp;

/// The fake adapter: answers `--version` with a supported version and otherwise runs the
/// fake agent of this binary.
fn adapter(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let exe = std::env::current_exe().unwrap();
    let path = dir.join("fake-claude-agent-acp");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 0.104.1; exit 0; fi\nexec '{}' {} \"$@\"\n",
        exe.display(),
        TestChild::agent_args().join(" ")
    );
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A fake Claude CLI instance on its own account folder `dir/<account>`, playing `scenario`.
fn instance(dir: &Path, account: &str, scenario: &str) -> Value {
    let folder = dir.join(account);
    std::fs::create_dir_all(&folder).unwrap();
    json!({
        "driver": "claude-cli",
        "command": [adapter(dir).display().to_string()],
        "env": {
            "CLAUDE_CONFIG_DIR": folder.display().to_string(),
            "CLAUDE_CODE_EXECUTABLE": "/bin/false",
            SCENARIO_ENV: scenario
        }
    })
}

fn config_dir(tag: &str) -> TestRepo {
    TestRepo::new(&format!("tui-cli-{tag}-cfg")).canonical()
}

fn run_inner(dir: &Path, inner: &str, instances: &Value, env: &[(&str, &str)]) {
    let providers = json!({ "instances": instances });
    // The tests answer requests: `cargo test` has no Nextest setup script that sets this.
    let mut all = vec![("CONNOR_PERMISSIONS", "ask")];
    all.extend_from_slice(env);
    TestChild::run(dir, (module_path!(), inner), &providers, &all);
}

/// A repo with the components `a`, `a/c`, `a/d` and `b`.
fn repo() -> TestRepo {
    let dir = TestRepo::new("tui-cli");
    for component in ["a", "a/c", "a/d", "b"] {
        std::fs::create_dir_all(dir.join(component)).unwrap();
        std::fs::write(dir.join(component).join(".connor.jsonc"), "{}").unwrap();
    }
    dir.canonical()
}

fn start(root: &Path, defaults: NewThreadDefaults) -> Controller {
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults,
        clients: ClientSource::Provider {
            effort: "high".to_string(),
        },
        max_steps: 10,
        compact_at_tokens: 0,
    })
}

/// New threads start in `a` on the CLI instance `instance`.
fn controller(root: &Path, instance: &str) -> Controller {
    start(
        root,
        NewThreadDefaults {
            scope: "a".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: Some(DefaultProvider::Cli(instance.to_string())),
            worktree: false,
        },
    )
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

/// Waits (at most 30 s) until `done` holds; the controller takes its messages meanwhile.
async fn until(c: &mut Controller, what: &str, done: impl Fn(&Controller) -> bool) {
    for _ in 0..600 {
        c.drain();
        if done(c) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(done(c), "timed out waiting until {what}: {}", said(c));
}

async fn asks(c: &mut Controller) {
    until(c, "the agent asks", |c| c.app.request.is_some()).await;
}

async fn ended(c: &mut Controller) {
    until(c, "the run ended", |c| !c.app.status.running).await;
}

/// The agent's text and the notices on the screen.
fn said(c: &Controller) -> String {
    let lines: Vec<&str> = c
        .app
        .transcript
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Assistant(text) | Entry::Notice(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    lines.join("\n")
}

fn open_id(c: &Controller) -> String {
    c.open.as_ref().unwrap().header.id.clone()
}

/// The saved threads as the list shows them: with the runs of this terminal.
fn rows(c: &Controller) -> Vec<ThreadSummary> {
    let mut rows = c.store.summaries().unwrap();
    c.mark_running(&mut rows);
    rows
}

fn status(c: &Controller, id: &str) -> ThreadRunStatus {
    rows(c)
        .into_iter()
        .find(|row| row.header.id == id)
        .unwrap()
        .status
}

/// The child of `parent` that waits for the user.
fn blocked_child(c: &Controller, parent: &str) -> Option<String> {
    rows(c)
        .into_iter()
        .find(|row| {
            row.header.origin.parent() == Some(parent) && row.status == ThreadRunStatus::Blocked
        })
        .map(|row| row.header.id)
}

/// The child asks to write outside its scope `a/c`; the user allows it in the thread list.
fn allow_child(c: &mut Controller, root: &Path, child: &str) {
    assert!(
        matches!(c.threads.approval(child), Some(Approval::Write { path, .. }) if path == "a/out.txt"),
        "{:?}",
        c.threads.approval(child)
    );
    let (_, thread, _) = ThreadStore::new(root).load(child).unwrap();
    assert_eq!(thread.scope, "a/c");
    c.refresh_threads();
    let row = c.app.threads.iter().find(|r| r.id == child).unwrap();
    assert_eq!((row.depth, row.waits), (1, true), "{row:?}");
    c.thread_act(child, crate::tui::panel::ThreadAct::Allow)
        .unwrap();
}

/// The agent says its model and effort when the session starts; Connor keeps and shows them.
#[test]
fn a_cli_thread_shows_the_model_and_the_effort_of_its_agent() {
    let dir = config_dir("model");
    let mut fake = instance(&dir, "claude-fake", "options-model");
    fake["displayName"] = json!("Claude (CLI)");
    run_inner(&dir, "model_inner", &json!({ "fake": fake }), &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn model_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    c.app.status = c.status();
    assert_eq!(c.app.status.runs_on, ["Claude (CLI)"], "not known yet");
    c.prepare_cli();
    let marker = root.join("a/session.pid");
    until(&mut c, "the adapter opens before Enter", |_| {
        std::fs::read_to_string(&marker).is_ok_and(|pid| !pid.is_empty())
    })
    .await;
    let pid = std::fs::read_to_string(&marker).unwrap();
    until(&mut c, "the session is ready", |c| {
        c.app.startup.as_ref().is_some_and(|s| s.ready())
    })
    .await;
    assert!(!c.app.status.running);
    type_line(&mut c, "go");
    ended(&mut c).await;
    assert_eq!(std::fs::read_to_string(marker).unwrap(), pid);
    let known = ["Claude (CLI)", "m1", "low"];
    assert_eq!(c.app.status.runs_on, known, "{}", said(&c));
    let id = open_id(&c);
    type_line(&mut c, "/status");
    let lines = &c.app.overlay.as_ref().unwrap().lines;
    let model = "Model      Claude (CLI) → m1 → low".to_string();
    assert!(lines.contains(&model), "{lines:?}");
    // Still known after a restart.
    drop(c);
    let mut c = controller(&root, "fake");
    c.open_thread(&id).unwrap();
    assert_eq!(c.app.status.runs_on, known);
}

/// `/model` lists what the agent CLI offers, without a prompt; a pick is kept on the thread
/// and its session goes on with it.
#[test]
fn the_model_list_has_the_models_of_an_agent_cli() {
    let dir = config_dir("model-list");
    let mut fake = instance(&dir, "claude-fake", "options-model");
    fake["displayName"] = json!("Claude (CLI)");
    run_inner(&dir, "model_list_inner", &json!({ "fake": fake }), &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn model_list_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "go");
    ended(&mut c).await;
    let ids = |c: &Controller| -> Vec<String> {
        let sheet = c.app.sheet.as_ref().unwrap();
        crate::tui::sheet::SheetHelpers::items(&sheet.rows)
            .filter(|item| item.id.starts_with("cli:"))
            .map(|item| item.id.clone())
            .collect()
    };
    type_line(&mut c, "/model");
    press(&mut c, KeyCode::Enter);
    assert_eq!(ids(&c), ["cli:fake"], "it opens at once");
    until(&mut c, "the models are listed", |c| ids(c).len() == 3).await;
    assert_eq!(ids(&c), ["cli:fake", "cli:fake/m1", "cli:fake/m2"]);
    let picked = c.app.sheet.as_ref().unwrap().picked().unwrap();
    assert_eq!(
        (picked.id.as_str(), picked.value.as_str()),
        ("cli:fake", "in use")
    );

    // The filter finds the name that the agent gives.
    type_line(&mut c, "M2");
    assert_eq!(c.app.sheet, None, "{:?}", c.app.flash);
    let header = &c.open.as_ref().unwrap().header;
    assert_eq!(
        (header.provider.as_str(), header.model.as_str()),
        ("cli:fake", "m2")
    );
    assert_eq!(c.app.status.runs_on, ["Claude (CLI)", "m2"]);
    type_line(&mut c, "go");
    ended(&mut c).await;
    assert_eq!(
        c.app.status.runs_on,
        ["Claude (CLI)", "m2", "high"],
        "{}",
        said(&c)
    );

    // Saved: the next list has them at once.
    drop(c);
    let mut c = controller(&root, "fake");
    type_line(&mut c, "/model");
    type_line(&mut c, "claude");
    assert_eq!(ids(&c).len(), 3);
}

/// #957: `/effort` on a CLI thread checks the levels its agent offers.
#[test]
fn a_cli_threads_effort_comes_from_its_agent() {
    let dir = config_dir("effort");
    let mut fake = instance(&dir, "claude-fake", "options-model");
    fake["displayName"] = json!("Codex (CLI)");
    let mut bare = instance(&dir, "claude-bare", "options-no-effort");
    bare["displayName"] = json!("Bare (CLI)");
    run_inner(
        &dir,
        "effort_inner",
        &json!({ "fake": fake, "bare": bare }),
        &[],
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn effort_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    c.app.status = c.status();
    type_line(&mut c, "go");
    ended(&mut c).await;
    assert_eq!(
        c.app.status.runs_on,
        ["Codex (CLI)", "m1", "low"],
        "{}",
        said(&c)
    );
    type_line(&mut c, "/effort high");
    assert!(
        said(&c).contains("effort high for this thread, from the next message"),
        "{}",
        said(&c)
    );
    assert_eq!(c.app.status.runs_on, ["Codex (CLI)", "m1", "high"]);
    type_line(&mut c, "/effort max");
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(
        flash.contains("Codex (CLI) offers effort low, high (not `max`)"),
        "{flash}"
    );
    c.app.input.take();
    type_line(&mut c, "go");
    ended(&mut c).await;
    assert_eq!(
        c.app.status.runs_on,
        ["Codex (CLI)", "m1", "high"],
        "{}",
        said(&c)
    );
    // Its agent has no effort selector.
    c.app.input.take();
    type_line(&mut c, "/model");
    until(&mut c, "the bare list was probed", |_| {
        CatalogCache::new(&root).read().contains_key("cli:bare")
    })
    .await;
    c.app.sheet = None;
    type_line(&mut c, "/model cli:bare");
    type_line(&mut c, "/effort low");
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(
        flash.contains("Bare (CLI) has no effort setting"),
        "{flash}"
    );
}

/// #957: an existing API thread moves to Codex and runs there.
#[test]
fn a_thread_switches_from_an_api_provider_to_codex() {
    let dir = config_dir("switch");
    let mut fake = instance(&dir, "claude-fake", "options-model");
    fake["displayName"] = json!("Codex (CLI)");
    run_inner(&dir, "switch_inner", &json!({ "fake": fake }), &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn switch_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(Vec::new()))),
        max_steps: 10,
        compact_at_tokens: 0,
    });
    c.app.status = c.status();
    type_line(&mut c, "/new api thread");
    let id = open_id(&c);
    assert_eq!(c.open.as_ref().unwrap().header.provider, "anthropic");
    type_line(&mut c, "/model cli:fake");
    assert_eq!(open_id(&c), id, "the same thread");
    let header = &c.open.as_ref().unwrap().header;
    assert_eq!(
        (header.provider.as_str(), header.model.as_str()),
        ("cli:fake", "claude-cli")
    );
    assert_eq!(header.effort, None);
    type_line(&mut c, "go");
    ended(&mut c).await;
    assert!(said(&c).contains("model=m1"), "{}", said(&c));
    assert_eq!(
        c.app.status.runs_on,
        ["Codex (CLI)", "m1", "low"],
        "{}",
        said(&c)
    );
}

/// The run stays open while the agent has a command in the background: messages go to it at
/// once, it hears of the end, and Esc stops the command.
#[test]
fn a_cli_run_stays_open_for_background_work() {
    let dir = config_dir("background");
    let instances = json!({ "fake": instance(&dir, "claude-fake", "background") });
    run_inner(&dir, "background_inner", &instances, &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn background_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "go");
    until(&mut c, "only the command goes on", |c| {
        c.app.only_background()
    })
    .await;
    let doing = c.app.status.activity.clone().unwrap().text;
    assert_eq!(doing, "In the background: npm test");
    assert!(c.app.status.running && c.app.run_reads_messages());
    type_line(&mut c, "how is it?");
    until(&mut c, "it answers", |c| {
        said(c).contains("heard: how is it?") && c.app.only_background()
    })
    .await;
    assert!(c.app.queue.is_empty());
    type_line(&mut c, "finish");
    ended(&mut c).await;
    let text = said(&c);
    assert!(text.contains("heard: [background]"), "{text}");
    assert!(text.contains("`npm test`: completed"), "{text}");

    type_line(&mut c, "go");
    until(&mut c, "only the command goes on", |c| {
        c.app.only_background()
    })
    .await;
    press(&mut c, KeyCode::Esc);
    ended(&mut c).await;
    assert_eq!(
        std::fs::read_to_string(root.join("a/stopped")).unwrap(),
        "t1"
    );
    let shown = format!("{:?}", c.app.transcript.entries);
    assert!(
        shown.contains("stopped in the background: `npm test`"),
        "{shown}"
    );
}

/// A message sent during a turn joins it; what waits when a turn starts goes along.
#[test]
fn a_cli_agent_gets_the_messages_sent_during_its_turn() {
    let dir = config_dir("steer");
    let instances = json!({ "fake": instance(&dir, "claude-fake", "steer") });
    run_inner(&dir, "steer_inner", &instances, &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn steer_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "go");
    until(&mut c, "the agent works", |c| {
        said(c).contains("prompt: go")
    })
    .await;
    assert!(c.app.run_reads_messages());
    type_line(&mut c, "also this");
    ended(&mut c).await;
    assert!(said(&c).contains("heard: also this"), "{}", said(&c));
    assert!(c.app.queue.is_empty());
    let id = open_id(&c);
    let texts = |c: &Controller| {
        let users = c.app.transcript.entries.iter().filter_map(|e| match e {
            Entry::User(text) | Entry::Assistant(text) => Some(text.clone()),
            _ => None,
        });
        users.collect::<Vec<_>>()
    };
    let first = ["go", "prompt: go", "also this", "heard: also this"];
    assert_eq!(texts(&c), first);

    // Left over from a stopped turn: both go along with the next message.
    let store = ThreadStore::new(&root);
    for text in ["old 1", "old 2"] {
        ThreadQueue::open(&store)
            .push(&id, NewQueued::new(text, QueuedFrom::User))
            .unwrap();
    }
    type_line(&mut c, "next");
    until(&mut c, "the agent works", |c| {
        said(c).contains("prompt: next + old 1 + old 2")
    })
    .await;
    assert!(c.app.queue.is_empty());
    type_line(&mut c, "end");
    ended(&mut c).await;
    // The saved thread has the messages at the same places.
    let shown = texts(&c);
    c.open_thread(&id).unwrap();
    assert_eq!(texts(&c), shown);
}

/// A live ask, its answers, the next message on the same agent session after a restart,
/// and a move to another instance with the history handoff (#544).
#[test]
fn a_cli_thread_asks_live_resumes_its_session_and_moves_to_another_instance() {
    let dir = config_dir("ask");
    let instances = json!({
        "fake": instance(&dir, "claude-fake", "full"),
        "echo": instance(&dir, "claude-echo", "echo"),
    });
    run_inner(&dir, "ask_inner", &instances, &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "go");
    // The write outside the scope waits inside the run.
    asks(&mut c).await;
    let id = open_id(&c);
    let request = c.app.request.as_ref().unwrap();
    assert!(
        matches!(&request.approval, Some(Approval::Write { path, .. }) if path == "b/out.txt"),
        "{request:?}"
    );
    assert!(c.app.status.running);
    assert_eq!(status(&c, &id), ThreadRunStatus::Blocked);
    c.choose("Allow this edit").unwrap();
    ended(&mut c).await;
    assert!(
        said(&c).contains("t1=allow t2=allow mode=default"),
        "{}",
        said(&c)
    );
    // It ended on the screen, so the list has nothing to tell.
    assert_eq!(status(&c, &id), ThreadRunStatus::Idle);

    // Connor starts again: the next message continues the agent's session.
    drop(c);
    let mut c = controller(&root, "fake");
    c.open_thread(&id).unwrap();
    type_line(&mut c, "again");
    asks(&mut c).await;
    c.choose("Don't allow it").unwrap();
    ended(&mut c).await;
    assert!(
        said(&c).contains("t1=allow t2=reject mode=default loaded"),
        "{}",
        said(&c)
    );
    // Connor's own `!cmd` does not run on a CLI thread.
    type_line(&mut c, "!ls");
    assert!(!c.app.status.running);
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("takes messages only"), "{flash}");

    // Another instance starts a new session; its first prompt carries the handoff.
    c.app.input.take();
    let home = TestRepo::new("tui-cli-home");
    c.settings_home = Some(home.to_path_buf());
    type_line(&mut c, "/model cli:echo");
    // The next start is on it too.
    let saved = std::fs::read_to_string(home.join(".connor/settings.jsonc")).unwrap();
    assert!(saved.contains("\"cli:echo\""), "{saved}");
    assert!(
        said(&c).contains("Moved from cli:fake/claude-cli to cli:echo/claude-cli"),
        "{}",
        said(&c)
    );
    let record = CliStates::new(&root).load(&id).unwrap();
    assert_eq!(
        (record.instance.as_str(), record.session_id),
        ("echo", None)
    );
    type_line(&mut c, "next step");
    ended(&mut c).await;
    let text = said(&c);
    assert!(
        text.contains("echo: [handoff] This conversation moved here from cli:fake/claude-cli"),
        "{text}"
    );
    assert!(
        text.contains("User: again") && text.contains("next step"),
        "{text}"
    );
    // The handoff goes once: the next message is only the message. An agent CLI reads no
    // message inside its turn, so one sent now is the next run.
    type_line(&mut c, "third");
    type_line(&mut c, "fourth");
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("starts when this run ends"), "{flash}");
    ended(&mut c).await;
    let text = said(&c);
    assert!(text.ends_with("echo: third\necho: fourth"), "{text}");
}

/// #670: a CLI thread's `delegate` over its turn's MCP server. The child is a CLI thread
/// under the caller; its request shows in the thread list while the call waits, and the
/// caller gets the child's result after the user answers.
#[test]
fn a_cli_turns_delegate_waits_for_the_childs_approval() {
    let dir = config_dir("delegate");
    let instances = json!({ "fake": instance(&dir, "claude", "delegate") });
    run_inner(&dir, "delegate_inner", &instances, &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn delegate_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "delegate it");
    let id = open_id(&c);
    until(&mut c, "the child asks", |c| {
        blocked_child(c, &id).is_some()
    })
    .await;
    let child = blocked_child(&c, &id).unwrap();
    assert!(c.app.status.running, "the caller waits");
    allow_child(&mut c, &root, &child);
    ended(&mut c).await;
    let text = said(&c);
    // A root thread is a lead, so its turn's server carries the lead tools too.
    assert!(
        text.contains("tools=delegate,propose_plan,todo,spawn_thread"),
        "{text}"
    );
    assert!(text.contains("child wrote=allow"), "{text}");
    assert!(
        text.contains(&format!("[delegated] thread `{child}` on `a/c`: done")),
        "{text}"
    );
}

/// #1026: a CLI turn that ends with an item `in_progress` leaves it `pending` on the saved
/// thread and in the TUI.
#[test]
fn a_cli_turn_lowers_a_stale_todo_item_at_its_end() {
    let dir = config_dir("todo");
    let instances = json!({ "fake": instance(&dir, "claude", "todo") });
    run_inner(&dir, "todo_inner", &instances, &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn todo_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "list the work");
    let id = open_id(&c);
    ended(&mut c).await;
    let text = said(&c);
    assert!(
        text.contains("todo error=false todo list saved (0 of 2 done)"),
        "{text}"
    );
    let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
    let items: Vec<(&str, TodoStatus)> = thread
        .todos
        .iter()
        .map(|item| (item.text.as_str(), item.status))
        .collect();
    assert_eq!(
        items,
        [("read", TodoStatus::Pending), ("fix", TodoStatus::Pending)]
    );
    let shown: Vec<TodoStatus> = c.app.todos.iter().map(|item| item.status).collect();
    assert_eq!(shown, [TodoStatus::Pending, TodoStatus::Pending]);
}

/// #783: a lead on a CLI instance gets the lead tools over its turn's MCP server. Its CLI
/// child's request goes to the user, never to the lead; the user's CLI run cap (here 1)
/// refuses a second CLI child.
#[test]
fn a_cli_lead_gets_the_lead_tools_and_its_cli_runs_are_capped() {
    let dir = config_dir("lead");
    let instances = json!({ "fake": instance(&dir, "claude", "lead") });
    let cap = [("CONNOR_THREADS_CLI_RUNS", "1")];
    run_inner(&dir, "lead_inner", &instances, &cap);
}

#[tokio::test(flavor = "multi_thread")]
async fn lead_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    type_line(&mut c, "/new split the work");
    let id = open_id(&c);
    type_line(&mut c, "lead it");
    // The lead's wait ends when the child asks; the child stays blocked for the user.
    ended(&mut c).await;
    let text = said(&c);
    assert!(
        text.contains("tools=delegate,propose_plan,todo,spawn_thread,list_threads,read_thread,wait_threads,prompt_thread,thread_options"),
        "{text}"
    );
    for word in ["approve", "deny", "grant"] {
        assert!(!text.contains(&format!("_{word}")), "{text}");
    }
    assert!(text.contains("first=error=false started thread"), "{text}");
    assert!(
        text.contains("second=error=true CLI run cap reached: your threads on CLI instances ran 1 times, the user's cap is 1"),
        "{text}"
    );
    assert!(text.contains("wait=error=false wait ended"), "{text}");
    let child = blocked_child(&c, &id).unwrap();
    allow_child(&mut c, &root, &child);
    until(&mut c, "the child ended", |c| !c.threads.is_running(&child)).await;
    let (_, thread, _) = ThreadStore::new(&root).load(&child).unwrap();
    let text = serde_json::to_string(&thread.messages).unwrap();
    assert!(text.contains("child wrote=allow"), "{text}");
}

/// #513: two Claude CLI accounts run side by side, each on its own `CLAUDE_CONFIG_DIR`; a
/// missing or signed-out instance says why and leaves the other threads alone; API keys
/// work as before.
#[test]
fn cli_accounts_run_side_by_side_and_a_broken_one_stays_apart() {
    let dir = config_dir("accounts");
    let mut gone = instance(&dir, "claude-gone", "full");
    gone["env"]["CLAUDE_CONFIG_DIR"] = json!(dir.join("never-signed-in").display().to_string());
    let mut no_adapter = instance(&dir, "claude-noadapter", "full");
    no_adapter["command"] = json!([dir.join("no-such-adapter").display().to_string()]);
    let codex_home = dir.join("codex-out");
    std::fs::create_dir_all(&codex_home).unwrap();
    let instances = json!({
        "work": instance(&dir, "claude-work", "whoami"),
        "home": instance(&dir, "claude-home", "whoami"),
        "gone": gone,
        "noadapter": no_adapter,
        "signedout": instance(&dir, "claude-out", "signedout"),
        "codex": { "driver": "codex-cli", "command": ["/bin/false"],
                   "env": { "CODEX_HOME": codex_home.display().to_string() } }
    });
    let env = [("OPENROUTER_API_KEY", "env-key-for-the-test")];
    run_inner(&dir, "accounts_inner", &instances, &env);
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    // No thread starts on a broken instance.
    for (id, reason) in [
        ("gone", "does not exist: sign in first"),
        ("noadapter", "the ACP adapter is not installed"),
        ("codex", "not signed in: run `CODEX_HOME="),
    ] {
        let mut c = controller(&root, id);
        type_line(&mut c, "go");
        assert!(c.open.is_none(), "{id}");
        assert!(said(&c).contains(reason), "{id}: {}", said(&c));
    }

    // Two accounts, each in its own terminal: both runs wait on an ask at the same time.
    let mut work = controller(&root, "work");
    let mut home = controller(&root, "home");
    for c in [&mut work, &mut home] {
        type_line(c, "go");
    }
    asks(&mut work).await;
    asks(&mut home).await;

    // A signed-out instance fails its own thread only.
    let mut out = controller(&root, "signedout");
    type_line(&mut out, "go");
    ended(&mut out).await;
    assert!(
        said(&out).contains("uthentication required"),
        "{}",
        said(&out)
    );

    // Each run names the account folder its adapter ran on.
    for (c, own, other) in [
        (&mut work, "claude-work", "claude-home"),
        (&mut home, "claude-home", "claude-work"),
    ] {
        assert_eq!(status(c, &open_id(c)), ThreadRunStatus::Blocked);
        c.choose("Don't allow it").unwrap();
        ended(c).await;
        let text = said(c);
        assert!(text.contains(&format!("{own} w1=reject")), "{text}");
        assert!(!text.contains(other), "{text}");
    }

    // A key from the environment and one from `/login` work with CLI instances set up.
    let mut c = controller(&root, "work");
    assert!(c.models.has_key(Provider::OpenRouter));
    assert!(!c.models.has_key(Provider::OpenAi));
    type_line(&mut c, "/login openai");
    type_line(&mut c, "sk-login-key-for-the-test");
    assert!(c.models.has_key(Provider::OpenAi), "{}", said(&c));
}

#[derive(clap::Parser)]
struct TuiLine {
    #[command(flatten)]
    args: TuiArgs,
}

/// What `connor tui` starts new threads with.
fn defaults(root: &Path) -> Result<NewThreadDefaults, String> {
    let line = TuiLine::parse_from(["tui", "--scope", "a", "--no-worktree"]);
    TuiCommand::defaults(&line.args, root)
}

/// #669: `CONNOR_PROVIDER` naming a CLI instance makes it the default of new threads, its
/// quota windows are kept after a turn (n/a before), and an unknown instance is an error
/// that names it, never another account.
#[test]
fn a_cli_instance_as_the_default_provider_and_its_quota() {
    let dir = config_dir("default");
    let instances = json!({ "quota": instance(&dir, "claude", "quota") });
    let env = [("CONNOR_PROVIDER", "cli:quota")];
    run_inner(&dir, "default_inner", &instances, &env);
    let env = [("CONNOR_PROVIDER", "cli:nope")];
    run_inner(&dir, "unknown_default_inner", &instances, &env);
}

#[tokio::test(flavor = "multi_thread")]
async fn default_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let quotas = CliQuotas::new(&root);
    assert_eq!(quotas.load("quota").five_hour, None, "n/a before a turn");
    let mut settings = defaults(&root).unwrap();
    settings.worktree = true;
    let mut c = start(&root, settings);
    c.prepare_cli();
    assert!(c.starting.is_some());
    type_line(&mut c, "go");
    assert!(c.app.startup.as_ref().unwrap().queued);
    assert!(c.app.input.text().is_empty());
    until(&mut c, "the thread opens", |c| c.open.is_some()).await;
    ended(&mut c).await;
    assert_eq!(
        c.app
            .transcript
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::User(text) if text == "go"))
            .count(),
        1
    );
    assert_eq!(c.open.as_ref().unwrap().header.provider, "cli:quota");
    assert!(said(&c).contains("done"), "{}", said(&c));

    let report = UsageReport::of(&rows(&c), PriceTable::current()).with_cli_quota(&root);
    let row = report
        .instances
        .iter()
        .find(|row| row.instance == "cli:quota")
        .unwrap();
    let quota = row.quota.as_ref().unwrap();
    let window = quota.five_hour.as_ref().unwrap();
    assert_eq!(
        window.utilization.as_ref().and_then(|u| u.as_f64()),
        Some(0.9)
    );
    assert_eq!(window.status.as_deref(), Some("allowed_warning"));
    assert_eq!(quota.weekly, None, "not reported, so n/a");
}

#[test]
fn unknown_default_inner() {
    if !TestChild::is_child() {
        return;
    }
    let err = defaults(&repo()).err().unwrap();
    assert!(
        err.contains("model.provider `cli:nope`: no CLI instance `nope`"),
        "{err}"
    );
}

/// #671: `/review`, `/init` and `/bisect` run on a CLI instance without an API key.
#[test]
fn structured_asks_run_on_a_cli_instance_without_an_api_key() {
    let dir = config_dir("one-shot");
    let instances = json!({ "oneshot": instance(&dir, "claude", "json") });
    run_inner(&dir, "structured_inner", &instances, &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn structured_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    std::fs::write(root.join(".connor.jsonc"), "{}").unwrap();
    std::fs::write(root.join(".gitignore"), ".connor-state/\n").unwrap();
    std::fs::write(
        root.join("a/.connor.md"),
        "# A\n\nOld.\n\n```connor\ncomponent a\n```\n",
    )
    .unwrap();
    std::fs::write(root.join("a/f.txt"), "one\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "base"],
    ] {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&*root)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    std::fs::write(root.join("a/f.txt"), "one\ntwo\n").unwrap();
    let overlay = |c: &Controller| {
        c.app
            .overlay
            .as_ref()
            .map_or_else(String::new, |view| view.lines.join("\n"))
    };

    let mut c = controller(&root, "oneshot");
    assert!(!Provider::ALL.into_iter().any(|p| c.models.has_key(p)));
    type_line(&mut c, "/new");
    type_line(&mut c, "/review HEAD");
    until(&mut c, "the review ended", |c| {
        overlay(c).contains("The model found no problems.")
    })
    .await;
    press(&mut c, KeyCode::Esc);

    type_line(&mut c, "/init");
    until(&mut c, "/init proposes a text", |c| {
        matches!(c.init, super::commands::InitState::Proposed(_))
    })
    .await;
    c.choose("Drop it").unwrap();
    c.app.overlay = None;

    type_line(&mut c, "/bisect tidy");
    until(&mut c, "the queue has an item", |c| {
        overlay(c).contains("1. Name")
    })
    .await;
    let queue = QueueStore::new(&root).load(&open_id(&c)).unwrap();
    assert_eq!(queue.last_reply(), Some("Plan ready"));
}

/// The session that waits for the first message has the hooks of its start: a change of them
/// before that message starts another session.
#[test]
fn a_change_of_the_hooks_before_the_first_message_starts_a_new_session() {
    let dir = config_dir("rules");
    let fake = instance(&dir, "claude-fake", "options-model");
    let env = [("CONNOR_TRUST_REPO", "1")];
    run_inner(&dir, "rules_inner", &json!({ "fake": fake }), &env);
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_inner() {
    if !TestChild::is_child() {
        return;
    }
    let root = repo();
    let mut c = controller(&root, "fake");
    c.prepare_cli();
    until(&mut c, "the session is ready", |c| {
        c.app.startup.as_ref().is_some_and(|s| s.ready())
    })
    .await;
    let marker = root.join("a/session.pid");
    let first = std::fs::read_to_string(&marker).unwrap();
    let hooks = json!({ "hooks": [{ "event": "pre_tool", "command": ["true"] }] });
    std::fs::write(root.join("a/.connor.jsonc"), hooks.to_string()).unwrap();
    type_line(&mut c, "go");
    ended(&mut c).await;
    assert_ne!(std::fs::read_to_string(marker).unwrap(), first);
}
