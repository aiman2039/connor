//! One scripted turn through the controller and the bridge: send, permission prompt,
//! allow once, finish. No model, no terminal.

use std::sync::Arc;

use connor_backend::agent::{Approval, ThreadQueue, ThreadStore};
use connor_backend::llm::{ModelSettings, Provider};
use serde_json::json;

use super::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults, UiEnd};
use super::keys::{Action, KeyMap, View};
use super::transcript::{Entry, ToolStatus};
use super::{ScriptedTurn, TuiCommand};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-test");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    dir.canonical()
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
            instance: None,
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

/// What the open thread waits for.
fn waiting(c: &Controller) -> Option<&Approval> {
    c.app.request.as_ref().and_then(|r| r.approval.as_ref())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_keeps_the_keys_when_a_request_appears() {
    let root = repo();
    let mut c = controller(&root);
    type_text(&mut c, "write it");
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "and ");
    settle(&mut c).await;
    assert!(c.app.request.is_some() && c.app.panel().is_none());
    type_text(&mut c, "do 1");
    assert_eq!(c.app.input.text(), "and do 1");
    press(&mut c, KeyCode::Enter);
    assert!(c.app.request.is_some(), "the message waits in the queue");
    assert_eq!(c.app.queue.len(), 1);
    assert!(c.app.panel().is_some(), "nothing is typed: it has the keys");
    // A letter puts the request off; without the letter it is back.
    press(&mut c, KeyCode::Char('x'));
    assert!(c.app.panel().is_none());
    press(&mut c, KeyCode::Backspace);
    assert!(c.app.panel().is_some());

    // "Tell Connor what to do instead" refuses the edit and queues the message.
    press(&mut c, KeyCode::Char('4'));
    assert!(c.app.telling() && c.app.request.is_some());
    type_text(&mut c, "use a/y.txt");
    press(&mut c, KeyCode::Enter);
    assert!(!c.app.telling() && c.app.request.is_none());
    settle(&mut c).await;
    assert!(!root.join("b/x.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_clears_the_message_and_quits_only_when_it_is_empty() {
    for modifier in [KeyModifiers::CONTROL, KeyModifiers::SUPER] {
        let mut c = controller(&repo());
        let ctrl_c = |c: &mut Controller| {
            let key = KeyEvent::new(KeyCode::Char('c'), modifier);
            c.dispatch(KeyMap::action(c.app.key_context(), key).unwrap());
        };
        type_text(&mut c, "draft");
        ctrl_c(&mut c);
        assert_eq!(c.app.input.text(), "");
        assert_eq!(c.ended(), None);
        // The cleared message is in the history.
        press(&mut c, KeyCode::Up);
        assert_eq!(c.app.input.text(), "draft");
        ctrl_c(&mut c);
        ctrl_c(&mut c);
        assert_eq!(c.ended(), None);
        let flash = c.app.flash.clone().unwrap_or_default();
        assert!(flash.contains("again to quit"), "{flash}");
        // Another key starts over.
        press(&mut c, KeyCode::Char('x'));
        press(&mut c, KeyCode::Backspace);
        ctrl_c(&mut c);
        assert_eq!(c.ended(), None);
        ctrl_c(&mut c);
        assert_eq!(c.ended(), Some(UiEnd::Idle));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_turn_with_a_permission_prompt() {
    let root = repo();
    let mut c = controller(&root);
    assert_eq!(c.app.view, View::Chat);
    for ch in "write it".chars() {
        press(&mut c, KeyCode::Char(ch));
    }
    press(&mut c, KeyCode::Enter);
    assert!(c.app.status.running, "send starts a background run");
    settle(&mut c).await;

    assert!(
        matches!(waiting(&c), Some(Approval::Write { path, .. }) if path == "b/x.txt"),
        "request: {:?}",
        c.app.request
    );
    assert!(c.app.transcript.entries.iter().any(|e| matches!(
        e,
        Entry::Tool(t) if t.name == "write_file" && t.status == ToolStatus::Waiting
    )));
    // The panel shows the edit itself, and names what "from now on" would open.
    let panel = c.app.request.as_ref().unwrap();
    assert!(
        panel.body.iter().any(|(_, l)| l.ends_with("+ hi")),
        "{panel:?}"
    );
    assert!(panel.options[1].label.contains("the whole repo"));
    // A letter never answers: it starts a message, and Enter queues it.
    type_text(&mut c, "also");
    assert!(c.app.request.is_some() && c.app.panel().is_none());
    assert_eq!(c.app.input.text(), "also");
    c.app.input.take();
    press(&mut c, KeyCode::Esc);
    assert!(c.app.panel().is_some());

    press(&mut c, KeyCode::Enter);
    assert!(c.app.request.is_none());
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
    press(&mut c, KeyCode::Tab);
    assert_eq!(c.app.view, View::Changes);
    press(&mut c, KeyCode::Tab);
    assert_eq!(c.app.view, View::Threads);
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.view, View::Chat);
    assert!(
        c.app
            .transcript
            .entries
            .contains(&Entry::Assistant("done".into()))
    );

    // Fork after the last finished reply: a child thread in the tree.
    type_text(&mut c, "/fork");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.threads.len(), 2);
    assert_eq!(c.app.threads[1].depth, 1);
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
    assert!(c.app.menu_open());
    assert_eq!(
        c.app.popup_selection().map(|s| s.line).as_deref(),
        Some("model"),
        "`/` and Enter by accident only open a list"
    );
    press(&mut c, KeyCode::Down);
    assert_eq!(c.app.popup.selected, 1);
    type_text(&mut c, "th");
    assert_eq!(
        c.app.popup_selection().map(|s| s.line).as_deref(),
        Some("threads")
    );
    press(&mut c, KeyCode::Tab);
    assert_eq!(c.app.input.text(), "/threads");
    press(&mut c, KeyCode::Esc);
    assert!(!c.app.menu_open(), "Esc closes the menu");
    press(&mut c, KeyCode::Backspace);
    assert!(c.app.menu_open(), "typing opens it again");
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

    // `?` on an empty input and `/help new` open the help window; Esc closes it.
    press(&mut c, KeyCode::Char('?'));
    assert_eq!(
        c.app.overlay.as_ref().map(|o| o.title.as_str()),
        Some("Help")
    );
    press(&mut c, KeyCode::Esc);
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
    assert_eq!(c.app.view, View::Threads);
    press(&mut c, KeyCode::Esc);
    assert_eq!(c.app.view, View::Chat);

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

    // `/clear` drops the context the model sees and empties the view; the thread log keeps
    // the old messages.
    press(&mut c, KeyCode::Char('3'));
    settle(&mut c).await;
    type_text(&mut c, "/clear");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.transcript.entries.len(), 1);
    let id = c.app.status.thread_id.clone().unwrap();
    let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert!(thread.messages.is_empty());
    c.open_thread(&id).unwrap();
    assert!(!c.app.transcript.entries.contains(&sent));

    // `/exit` is `/quit`.
    type_text(&mut c, "/exit");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.ended(), Some(UiEnd::Idle));
}

fn scripted_controller(root: &std::path::Path, turns: serde_json::Value) -> Controller {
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

fn reply(text: &str) -> serde_json::Value {
    json!({ "content": [{ "type": "text", "text": text }], "stop": "end_turn" })
}

fn ctrl(c: &mut Controller, ch: char) {
    let key = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
    if let Some(action) = KeyMap::action(c.app.key_context(), key) {
        c.dispatch(action);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_sent_during_a_run_wait_for_the_permission_and_then_join_the_run() {
    let root = repo();
    let mut c = scripted_controller(
        &root,
        json!([
            { "content": [{ "type": "tool_use", "id": "c1", "name": "write_file",
                            "input": { "path": "b/x.txt", "content": "hi" } }],
              "stop": "tool_use" },
            reply("written, tested and linted"),
            reply("released"),
        ]),
    );
    type_text(&mut c, "write it");
    press(&mut c, KeyCode::Enter);
    assert!(c.app.status.running);

    // Enter during the run queues each message on the thread (the store keeps them).
    type_text(&mut c, "then test");
    press(&mut c, KeyCode::Enter);
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("reads it after this step"), "{flash}");
    type_text(&mut c, "and lint");
    press(&mut c, KeyCode::Enter);
    let texts: Vec<_> = c.app.queue.iter().map(|q| q.text.as_str()).collect();
    assert_eq!(texts, ["then test", "and lint"]);
    let id = c.app.status.thread_id.clone().unwrap();
    let store = ThreadStore::new(&root);
    assert_eq!(ThreadQueue::open(&store).items(&id).unwrap().len(), 2);
    assert!(c.app.input.text().is_empty());
    type_text(&mut c, "/queue");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    assert!(c.app.transcript.entries.iter().any(|e| matches!(
        e,
        Entry::Notice(n) if n.contains("queued (2;") && n.contains("2. and lint")
    )));

    // The run pauses for a permission: the queue waits.
    settle(&mut c).await;
    assert!(c.app.request.is_some());
    assert_eq!(c.app.queue.len(), 2);

    // `/queue add` is for after the run.
    type_text(&mut c, "/queue add release it");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.queue.len(), 3, "{:?}", c.app.flash);

    // Allow (the request is back after Enter): the run reads both messages after the step;
    // the third one is the next run.
    assert!(c.app.panel().is_some());
    press(&mut c, KeyCode::Char('1'));
    settle(&mut c).await;
    assert!(c.app.queue.is_empty());
    let entries = &c.app.transcript.entries;
    let at = entries
        .iter()
        .position(|e| *e == Entry::User("then test".into()))
        .unwrap();
    assert_eq!(
        entries[at..],
        [
            Entry::User("then test".into()),
            Entry::User("and lint".into()),
            Entry::Assistant("written, tested and linted".into()),
            Entry::User("release it".into()),
            Entry::Assistant("released".into()),
        ]
    );
    // Opened again, the messages are at the same place.
    let (_, thread, _) = store.load(&id).unwrap();
    let said: Vec<_> = connor_backend::agent::DisplayHelpers::items(&thread)
        .into_iter()
        .filter_map(|item| match item {
            connor_backend::agent::DisplayItem::Block {
                block: connor_backend::llm::ContentBlock::Text { text },
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        said[1..],
        [
            "then test",
            "and lint",
            "written, tested and linted",
            "release it",
            "released"
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_keeps_the_queue_for_the_user_and_drop_and_send_act_on_it() {
    let root = repo();
    let mut c = scripted_controller(&root, json!([reply("one"), reply("two"), reply("three")]));
    type_text(&mut c, "first");
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "later");
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "/queue clear");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.flash.as_deref(), Some("dropped 1 queued message(s)"));
    assert!(c.app.queue.is_empty());

    type_text(&mut c, "again");
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "and more");
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Esc);
    assert!(c.app.status.cancelling);
    settle(&mut c).await;
    // A cancel does not drain the queue: it waits for the user.
    assert_eq!(c.app.queue.len(), 2);
    assert!(c.app.transcript.entries.iter().any(|e| matches!(
        e,
        Entry::Notice(n) if n.contains("2 queued message(s) kept")
    )));
    type_text(&mut c, "/queue drop 2");
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.app.queue.len(), 1);
    type_text(&mut c, "/queue send");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    assert!(c.app.queue.is_empty());
    let entries = &c.app.transcript.entries;
    assert!(entries.contains(&Entry::User("again".into())));
    assert!(!entries.contains(&Entry::User("and more".into())));
}

#[tokio::test(flavor = "multi_thread")]
async fn arrows_cycle_this_threads_history_and_ctrl_r_searches_it() {
    let root = repo();
    let mut c = scripted_controller(&root, json!([reply("1"), reply("2"), reply("3")]));
    for text in ["fix the parser", "add a test", "run the parser tests"] {
        type_text(&mut c, text);
        press(&mut c, KeyCode::Enter);
        settle(&mut c).await;
    }
    type_text(&mut c, "/help");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    c.app.overlay = None;

    // ↑ from a draft: newest first; ↓ walks back to the draft.
    type_text(&mut c, "dra");
    press(&mut c, KeyCode::Up);
    assert_eq!(c.app.input.text(), "/help");
    assert!(
        !c.app.menu_open(),
        "a recalled command keeps the popup closed"
    );
    press(&mut c, KeyCode::Up);
    assert_eq!(c.app.input.text(), "run the parser tests");
    for _ in 0..3 {
        press(&mut c, KeyCode::Up);
    }
    assert_eq!(c.app.input.text(), "fix the parser", "stops at the oldest");
    press(&mut c, KeyCode::Down);
    assert_eq!(c.app.input.text(), "add a test");
    for _ in 0..3 {
        press(&mut c, KeyCode::Down);
    }
    assert_eq!(c.app.input.text(), "dra");

    // Multi-line input: ↑ moves the cursor first; history only from the first line.
    c.dispatch(Action::Newline);
    type_text(&mut c, "x");
    press(&mut c, KeyCode::Up);
    assert_eq!(c.app.input.text(), "dra\nx");
    press(&mut c, KeyCode::Up);
    assert_eq!(c.app.input.text(), "/help");
    c.app.input.take();

    // The `/` popup keeps ↑ ↓ while it is open.
    press(&mut c, KeyCode::Char('/'));
    press(&mut c, KeyCode::Down);
    assert_eq!((c.app.input.text(), c.app.popup.selected), ("/", 1));
    c.app.input.take();

    // Ctrl+R: type to filter, Ctrl+R for older, Esc restores, Enter keeps.
    type_text(&mut c, "keep me");
    ctrl(&mut c, 'r');
    type_text(&mut c, "parser");
    assert_eq!(c.app.input.text(), "run the parser tests");
    ctrl(&mut c, 'r');
    assert_eq!(c.app.input.text(), "fix the parser");
    press(&mut c, KeyCode::Esc);
    assert!(c.app.search.is_none());
    assert_eq!(c.app.input.text(), "keep me");
    ctrl(&mut c, 'r');
    type_text(&mut c, "add");
    press(&mut c, KeyCode::Enter);
    assert!(c.app.search.is_none() && !c.app.status.running);
    assert_eq!(c.app.input.text(), "add a test");
    c.app.input.take();

    // History is saved and comes back in a new session for the same thread.
    let id = c.app.status.thread_id.clone().unwrap();
    drop(c);
    let mut again = scripted_controller(&root, json!([]));
    again.open_thread(&id).unwrap();
    press(&mut again, KeyCode::Up);
    assert_eq!(again.app.input.text(), "/help");
    assert!(
        connor_backend::scope::UserState::dir(&root)
            .join("tui-history.jsonl")
            .is_file()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_g_edits_the_input_in_the_editor() {
    let root = repo();
    let mut c = scripted_controller(&root, json!([]));
    type_text(&mut c, "draft");
    ctrl(&mut c, 'g');
    let text = c.take_editor_request().unwrap();
    assert!(c.take_editor_request().is_none());

    // What the main loop does between suspend and resume, with a fake `$EDITOR`.
    let editor = super::system::external::tests::fake_editor(&root.join("bin"), true);
    let result = super::system::external::ExternalEditor { command: editor }.edit(&text);
    c.editor_finished(result);
    assert_eq!(c.app.input.text(), "draft and more");

    let failing = super::system::external::tests::fake_editor(&root.join("bin"), false);
    ctrl(&mut c, 'g');
    let text = c.take_editor_request().unwrap();
    let result = super::system::external::ExternalEditor { command: failing }.edit(&text);
    c.editor_finished(result);
    assert_eq!(c.app.input.text(), "draft and more");
    assert!(
        c.app
            .flash
            .as_deref()
            .is_some_and(|f| f.contains("unchanged"))
    );

    // `/editor` does the same as Ctrl+G.
    c.app.input.take();
    type_text(&mut c, "/editor");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    assert_eq!(c.take_editor_request().as_deref(), Some(""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cli_agents_live_ask_shows_the_prompt_and_the_key_answers_it() {
    let dir = repo();
    let mut c = controller(&dir);
    type_text(&mut c, "/new");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Enter);
    assert!(c.app.status.thread_id.is_some());
    let (reply, answer) = tokio::sync::oneshot::channel();
    c.handle(super::bridge::BridgeMsg::Ask {
        approval: Approval::Write {
            path: "b/out.txt".to_string(),
            reason: "outside the scope `a`".to_string(),
        },
        reply,
    });
    assert!(c.app.request.is_some());
    // The key answers the waiting run; no new run starts.
    press(&mut c, KeyCode::Char('3'));
    assert!(c.app.request.is_none());
    assert!(!c.app.status.running);
    assert_eq!(answer.await.unwrap(), connor_backend::agent::Decision::Deny);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_from_another_view_gives_the_draft_back() {
    let root = repo();
    let mut c = scripted_controller(&root, json!([reply("one")]));
    type_text(&mut c, "first");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    type_text(&mut c, "my draft");

    // `/` in Changes opens the menu; Esc goes back to the view and keeps the draft.
    press(&mut c, KeyCode::Tab);
    press(&mut c, KeyCode::Char('/'));
    assert!(c.app.menu_open());
    assert_eq!(c.app.shown(), View::Changes, "the changes stay on screen");
    type_text(&mut c, "stat");
    press(&mut c, KeyCode::Esc);
    assert_eq!((c.app.view, c.app.over), (View::Changes, None));
    assert_eq!(c.app.input.text(), "my draft");

    // A command that runs gives it back too.
    press(&mut c, KeyCode::Char('/'));
    type_text(&mut c, "status");
    press(&mut c, KeyCode::Enter);
    assert_eq!(
        c.app.overlay.take().map(|o| o.title).as_deref(),
        Some("Status")
    );
    assert_eq!(c.app.input.text(), "my draft");
    assert_eq!(c.app.shown(), View::Chat);
}

#[tokio::test(flavor = "multi_thread")]
async fn esc_in_the_menu_drops_a_search_and_keeps_a_whole_command() {
    let mut c = controller(&repo());
    type_text(&mut c, "/mod");
    press(&mut c, KeyCode::Esc);
    assert_eq!(c.app.input.text(), "");
    type_text(&mut c, "/new");
    press(&mut c, KeyCode::Esc);
    assert_eq!(c.app.input.text(), "/new");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_line_left_with_tab_gives_the_draft_back() {
    let root = repo();
    let mut c = scripted_controller(&root, json!([reply("one")]));
    type_text(&mut c, "first");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    type_text(&mut c, "my draft");
    press(&mut c, KeyCode::Tab);
    press(&mut c, KeyCode::Char('/'));
    type_text(&mut c, "rename x");
    press(&mut c, KeyCode::Tab);
    assert_eq!(c.app.input.text(), "my draft", "no command line is left");
    // The next command line starts from this view and from the same draft.
    let view = c.app.view;
    c.dispatch(Action::OpenMenu);
    assert_eq!(c.app.shown(), view);
    press(&mut c, KeyCode::Esc);
    assert_eq!((c.app.view, c.app.input.text()), (view, "my draft"));
}
