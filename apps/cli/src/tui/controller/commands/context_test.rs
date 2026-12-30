//! `/context` through the controller: the list, its switches, pins, the text around
//! messages. Scripted model, no terminal.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::{KeptContext, KeptFor, PromptParts, ThreadStore};
use connor_backend::llm::{ModelClient, ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use crate::tui::controller::context_kept::Holds;
use crate::tui::controller::context_rows::ContextLines;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::sheet::{SheetHelpers, SheetItem, SheetRow};
use crate::tui::system::external::EditTarget;
use crate::tui::transcript::Entry;
use crate::tui::{ScriptedTurn, TuiCommand};

const META: &str = r#"{ "prompt": { "userPrefix": "BE KIND", "userSuffix": "BE SHORT" } }"#;

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-context");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/f.txt"), "PINNED TEXT\n").unwrap();
    std::fs::write(dir.join(".connor.jsonc"), META).unwrap();
    dir.canonical()
}

fn controller(root: &Path, replies: usize) -> (Controller, Arc<ModelClient>) {
    let turn = json!({ "content": [{ "type": "text", "text": "ok" }], "stop": "end_turn" });
    let turns: Vec<ScriptedTurn> = (0..replies)
        .map(|_| serde_json::from_value(turn.clone()).unwrap())
        .collect();
    let client = Arc::new(TuiCommand::scripted(turns));
    let c = Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(client.clone()),
        max_steps: 10,
        compact_at_tokens: 0,
    });
    (c, client)
}

fn press(c: &mut Controller, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = KeyMap::action(c.app.key_context(), key) {
        c.dispatch(action);
    }
}

fn enter(c: &mut Controller, line: &str) {
    c.app.sheet = None;
    c.app.input.restore(line.to_string());
    c.dispatch(crate::tui::keys::Action::Send);
}

/// Waits for the run, and for the pack the context list reads.
async fn settle(c: &mut Controller) {
    while c.app.status.running || c.reading_pack {
        assert!(c.next().await, "bridge closed during a run");
    }
}

fn row(c: &Controller, id: &str) -> Option<SheetItem> {
    let sheet = c.app.sheet.as_ref()?;
    sheet.rows.iter().find_map(|r| match r {
        SheetRow::Item(item) if item.id == id => Some(item.clone()),
        _ => None,
    })
}

/// Moves to the row `id` of the open list.
fn select(c: &mut Controller, id: &str) {
    let sheet = c.app.sheet.as_mut().unwrap();
    sheet.selected = SheetHelpers::position(&sheet.rows, id).unwrap();
}

/// Chooses how long what is added holds.
fn hold(c: &mut Controller, name: &str) {
    for _ in 0..4 {
        press(c, KeyCode::Left);
    }
    let options = |c: &Controller| c.app.sheet.as_ref().unwrap().choice.clone().unwrap();
    let at = options(c).options.iter().position(|o| o == name).unwrap();
    for _ in 0..at {
        press(c, KeyCode::Right);
    }
    assert_eq!(options(c).selected, at);
}

/// The system prompt and the messages of request `n`.
fn sent(client: &ModelClient, n: usize) -> String {
    let ModelClient::Scripted(scripted) = client else {
        unreachable!()
    };
    let request = &scripted.requests()[n];
    format!("{:?} {:?}", request.system, request.messages.last())
}

/// Opens the list at the row `id`.
async fn list(c: &mut Controller, id: &str) {
    enter(c, "/context");
    settle(c).await;
    select(c, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_context_list_switches_the_text_around_messages_per_thread() {
    let root = repo();
    let (mut c, client) = controller(&root, 3);
    enter(&mut c, "one");
    settle(&mut c).await;
    let first = sent(&client, 0);
    assert!(first.contains("BE KIND") && first.contains("BE SHORT"));

    list(&mut c, "parts").await;
    let before = row(&c, "part:message prefix").unwrap();
    assert_eq!(before.label, "Before: \"BE KIND\"");
    // Connor's own prompt is a list of its own. Enter shows a text that cannot change; Esc
    // goes back one step.
    press(&mut c, KeyCode::Enter);
    assert!(row(&c, "part:message prefix").is_none());
    select(&mut c, "part:instructions");
    press(&mut c, KeyCode::Char(' '));
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("is always sent"), "{flash}");
    press(&mut c, KeyCode::Enter);
    let overlay = c.app.overlay.as_ref().unwrap();
    assert_eq!(overlay.title, "Connor's instructions · read only");
    press(&mut c, KeyCode::Esc);
    press(&mut c, KeyCode::Esc);
    settle(&mut c).await;
    // Space switches a part; x does not remove what every thread has.
    select(&mut c, "part:message prefix");
    press(&mut c, KeyCode::Char('x'));
    assert_eq!(row(&c, "part:message prefix").unwrap(), before);
    press(&mut c, KeyCode::Char(' '));
    assert_eq!(row(&c, "part:message prefix").unwrap().value, "off");
    press(&mut c, KeyCode::Esc);
    assert!(c.app.sheet.is_none());

    enter(&mut c, "two");
    settle(&mut c).await;
    let second = sent(&client, 1);
    assert!(!second.contains("BE KIND"), "{second}");
    assert!(second.contains("BE SHORT"), "{second}");

    // The switch is saved with the thread, and Space turns it on again.
    let id = c.app.status.thread_id.clone().unwrap();
    let (_, saved, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert!(saved.prompt_parts.off.contains("message prefix"));
    list(&mut c, "part:message prefix").await;
    press(&mut c, KeyCode::Char(' '));
    enter(&mut c, "three");
    settle(&mut c).await;
    assert!(sent(&client, 2).contains("BE KIND"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_opens_at_once_and_fills_when_the_code_index_is_read() {
    let root = repo();
    let (mut c, _) = controller(&root, 0);
    enter(&mut c, "/context");
    assert_eq!(row(&c, "parts").unwrap().hint, "reading…");
    assert!(row(&c, "new-text").is_some());
    settle(&mut c).await;
    assert_ne!(row(&c, "parts").unwrap().hint, "reading…");
    // From then on it is in memory: no second read.
    enter(&mut c, "/context");
    assert!(row(&c, "parts").unwrap().hint != "reading…" && !c.reading_pack);
    // A closed list stays closed when a read ends.
    let meta = root.join(".connor.jsonc");
    std::fs::write(&meta, META.replace("KIND", "CALM")).unwrap();
    enter(&mut c, "/context");
    assert!(c.reading_pack);
    c.app.sheet = None;
    settle(&mut c).await;
    assert!(c.app.sheet.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn choices_made_before_the_first_message_reach_the_new_thread() {
    let root = repo();
    let (mut c, client) = controller(&root, 1);
    list(&mut c, "part:message suffix").await;
    press(&mut c, KeyCode::Char(' '));
    c.keep_file(Holds::Thread, "a/f.txt").unwrap();
    settle(&mut c).await;
    assert!(c.app.status.thread_id.is_none(), "no thread is started");
    assert!(row(&c, "part:pin: a/f.txt").is_some(), "{:?}", c.app.sheet);

    enter(&mut c, "one");
    settle(&mut c).await;
    let first = sent(&client, 0);
    assert!(first.contains("PINNED TEXT"), "{first}");
    assert!(
        first.contains("BE KIND") && !first.contains("BE SHORT"),
        "{first}"
    );

    // x removes a file from the thread.
    list(&mut c, "part:pin: a/f.txt").await;
    press(&mut c, KeyCode::Char('x'));
    assert!(row(&c, "part:pin: a/f.txt").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_the_text_around_messages_saves_only_a_valid_file() {
    let root = repo();
    let (mut c, _) = controller(&root, 0);
    list(&mut c, "edit").await;
    press(&mut c, KeyCode::Enter);
    let request = c.take_edit().unwrap();
    assert_eq!(request.target, EditTarget::Meta { folder: ".".into() });
    assert_eq!(request.text, META);

    c.finish_edit(&request, Ok("{ broken".into()));
    assert!(matches!(
        c.app.transcript.entries.last(),
        Some(Entry::Notice(n)) if n.contains("not saved")
    ));
    let file = root.join(".connor.jsonc");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), META, "put back");

    let next = META.replace("BE KIND", "BE CALM");
    c.finish_edit(&request, Ok(next));
    settle(&mut c).await;
    // Enter on the text opens the file that has it.
    select(&mut c, "part:message prefix");
    press(&mut c, KeyCode::Enter);
    let request = c.take_edit().unwrap();
    assert_eq!(request.target, EditTarget::Meta { folder: ".".into() });
    assert!(request.text.contains("BE CALM"), "{}", request.text);
}

/// Opens what Enter asked for in the in-app editor, replaces its text, saves and closes.
fn edit(c: &mut Controller, was: &str, text: &str) {
    let request = c.take_edit().unwrap();
    assert_eq!(request.text, was);
    c.open_embedded(request);
    let keys = |c: &mut Controller, keys: &str| {
        for ch in keys.chars() {
            c.embedded_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
    };
    keys(c, "ggdGi");
    keys(c, text);
    c.embedded_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    keys(c, ":wq");
    c.embedded_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let message = c.app.embedded.as_ref().map(|e| e.message.clone());
    assert_eq!(message, None, "saved and closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_conversation_is_edited_from_the_list_and_the_model_reads_the_change() {
    let root = repo();
    let (mut c, client) = controller(&root, 2);
    enter(&mut c, "use the old name");
    settle(&mut c).await;
    enter(&mut c, "/context");
    settle(&mut c).await;
    assert_eq!(
        row(&c, "history").unwrap().label,
        "Conversation: 2 messages"
    );
    assert!(row(&c, "part:summary").is_none());
    select(&mut c, "history");
    press(&mut c, KeyCode::Enter);
    let rows = |c: &Controller| -> Vec<String> {
        let sheet = c.app.sheet.as_ref().unwrap();
        SheetHelpers::items(&sheet.rows)
            .map(|i| i.label.clone())
            .collect()
    };
    assert_eq!(rows(&c), ["You: use the old name", "Reply: ok"]);
    // The newest is chosen; the first one is changed.
    assert_eq!(c.app.sheet.as_ref().unwrap().selected, 1);
    select(&mut c, "0:0");
    press(&mut c, KeyCode::Enter);
    edit(&mut c, "use the old name", "use the NEW name");
    assert_eq!(rows(&c), ["You: use the NEW name", "Reply: ok"]);

    // It is saved with the thread, and Esc goes back to the row it came from.
    let id = c.app.status.thread_id.clone().unwrap();
    let (_, saved, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert_eq!(saved.history()[0].text(), Some("use the NEW name"));
    press(&mut c, KeyCode::Esc);
    settle(&mut c).await;
    assert_eq!(
        c.app.sheet.as_ref().unwrap().picked().unwrap().id,
        "history"
    );

    enter(&mut c, "go on");
    settle(&mut c).await;
    let ModelClient::Scripted(scripted) = client.as_ref() else {
        unreachable!()
    };
    let asked = format!("{:?}", scripted.requests()[1].messages);
    assert!(
        asked.contains("use the NEW name") && !asked.contains("old name"),
        "{asked}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_connor_adds_is_edited_from_the_list() {
    let root = repo();
    std::fs::write(root.join("AGENTS.md"), "RULE ONE\n").unwrap();
    let (mut c, client) = controller(&root, 1);
    enter(&mut c, "/context");
    c.keep_file(Holds::Thread, "a/f.txt").unwrap();
    settle(&mut c).await;
    // A pin takes the new text of its file.
    select(&mut c, "part:pin: a/f.txt");
    press(&mut c, KeyCode::Enter);
    edit(&mut c, "PINNED TEXT\n", "PINNED AGAIN");
    settle(&mut c).await;
    select(&mut c, "parts");
    press(&mut c, KeyCode::Enter);
    select(&mut c, "part:AGENTS.md");
    press(&mut c, KeyCode::Enter);
    edit(&mut c, "RULE ONE\n", "RULE TWO");
    let rules = std::fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert_eq!(rules.trim_end(), "RULE TWO");
    settle(&mut c).await;

    enter(&mut c, "go");
    settle(&mut c).await;
    let sent = sent(&client, 0);
    assert!(
        sent.contains("PINNED AGAIN") && sent.contains("RULE TWO"),
        "{sent}"
    );
    assert!(
        !sent.contains("PINNED TEXT") && !sent.contains("RULE ONE"),
        "{sent}"
    );
}

fn type_text(c: &mut Controller, text: &str) {
    for ch in text.chars() {
        press(c, KeyCode::Char(ch));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_note_and_a_pin_are_added_inside_the_list() {
    let root = repo();
    let (mut c, client) = controller(&root, 1);
    enter(&mut c, "/context");
    settle(&mut c).await;

    // Esc goes back one step, to the same row.
    select(&mut c, "new-text");
    press(&mut c, KeyCode::Enter);
    let title = |c: &Controller| c.app.sheet.as_ref().unwrap().title.clone();
    assert_eq!(title(&c), "Add text");
    press(&mut c, KeyCode::Esc);
    settle(&mut c).await;
    let picked = |c: &Controller| c.app.sheet.as_ref().unwrap().picked().unwrap().id;
    assert_eq!(picked(&c), "new-text");

    // An empty note is not added; a typed one is, and the list shows it.
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Enter);
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("write the text first"), "{flash}");
    type_text(&mut c, "the API is v2");
    hold(&mut c, "next");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    assert_eq!(row(&c, "notes").unwrap().label, "the API is v2");
    assert_eq!(c.app.input.text(), "", "nothing lands in the message");

    // The file list narrows while the user types.
    select(&mut c, "new-pin");
    press(&mut c, KeyCode::Enter);
    assert_eq!(title(&c), "Add a file");
    type_text(&mut c, "f.txt");
    hold(&mut c, "thread");
    assert_eq!(picked(&c), "a/f.txt");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    assert_eq!(picked(&c), "part:pin: a/f.txt");

    press(&mut c, KeyCode::Esc);
    assert!(c.app.sheet.is_none());
    enter(&mut c, "go");
    settle(&mut c).await;
    let sent = sent(&client, 0);
    assert!(
        sent.contains("PINNED TEXT") && sent.contains("the API is v2"),
        "{sent}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_outside_the_repo_is_found_added_and_edited() {
    let root = repo();
    let other = connor_backend::scope::TestRepo::new("tui-context-outside").canonical();
    std::fs::create_dir_all(other.join("Docs")).unwrap();
    std::fs::write(other.join("Docs/style.md"), "OUTSIDE\n").unwrap();
    std::fs::write(other.join("Docs/.hidden"), "h").unwrap();
    let (mut c, client) = controller(&root, 1);
    list(&mut c, "new-pin").await;
    press(&mut c, KeyCode::Enter);
    // Enter goes into the folder; the names narrow while the user types.
    type_text(&mut c, &format!("{}/do", other.display()));
    press(&mut c, KeyCode::Enter);
    let sheet = c.app.sheet.as_ref().unwrap();
    assert_eq!(sheet.query, Some(format!("{}/Docs/", other.display())));
    assert_eq!(sheet.rows.len(), 1, "{:?}", sheet.rows);
    hold(&mut c, "thread");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    let picked = c.app.sheet.as_ref().unwrap().picked().unwrap().id;
    let file = other.join("Docs/style.md").display().to_string();
    assert_eq!(picked, format!("part:pin: {file}"));

    // An edit keeps the final newline of the file, and the pin takes the new text.
    c.save_context_file(&file, "CHANGED").unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "CHANGED\n");
    c.app.sheet = None;
    enter(&mut c, "go");
    settle(&mut c).await;
    let sent = sent(&client, 0);
    assert!(sent.contains("CHANGED"), "{sent}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_for_every_message_is_added_changed_and_removed() {
    let root = repo();
    std::fs::write(root.join("style.md"), "STYLE\n").unwrap();
    let meta = META.replace(
        "\"userPrefix\"",
        "\"files\": [\"style.md\"], \"userPrefix\"",
    );
    std::fs::write(root.join(".connor.jsonc"), meta).unwrap();
    let (mut c, client) = controller(&root, 3);
    list(&mut c, "new-text").await;
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "Answer in short");
    hold(&mut c, "thread");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    let picked = |c: &Controller| c.app.sheet.as_ref().unwrap().picked().unwrap();
    assert_eq!(picked(&c).label, "Answer in short");
    assert_eq!(row(&c, "part:file: style.md").unwrap().value, "file");
    enter(&mut c, "one");
    settle(&mut c).await;
    enter(&mut c, "two");
    settle(&mut c).await;
    let second = sent(&client, 1);
    assert!(
        second.contains("Answer in short") && second.contains("STYLE"),
        "{second}"
    );

    // Enter changes it at its place.
    enter(&mut c, "/context");
    settle(&mut c).await;
    let id = PromptParts::text_source("Answer in short");
    select(&mut c, &format!("part:{id}"));
    press(&mut c, KeyCode::Enter);
    edit(&mut c, "Answer in short", "Answer in French");
    settle(&mut c).await;
    assert_eq!(picked(&c).label, "Answer in French");
    press(&mut c, KeyCode::Char('x'));
    assert!(
        row(
            &c,
            &format!("part:{}", PromptParts::text_source("Answer in French"))
        )
        .is_none()
    );
    select(&mut c, "part:file: style.md");
    press(&mut c, KeyCode::Char(' '));
    enter(&mut c, "three");
    settle(&mut c).await;
    let third = sent(&client, 2);
    assert!(
        !third.contains("Answer in") && !third.contains("STYLE"),
        "{third}"
    );
}

/// What the user adds is there in the next thread and after a restart, until it is removed.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_kept_for_every_thread_outlives_the_thread_and_connor() {
    let root = repo();
    let (mut c, _) = controller(&root, 0);
    list(&mut c, "new-pin").await;
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "f.txt");
    // For this project, when nothing else is chosen.
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    list(&mut c, "new-text").await;
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "Answer in short");
    hold(&mut c, "everywhere");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;

    let (mut c, client) = controller(&root, 2);
    enter(&mut c, "one");
    settle(&mut c).await;
    let first = sent(&client, 0);
    assert!(
        first.contains("PINNED TEXT") && first.contains("Answer in short"),
        "{first}"
    );

    // Space turns it off in this thread only.
    list(&mut c, "part:file: a/f.txt").await;
    press(&mut c, KeyCode::Char(' '));
    assert_eq!(row(&c, "part:file: a/f.txt").unwrap().value, "off");
    enter(&mut c, "/new");
    list(&mut c, "part:file: a/f.txt").await;
    assert_eq!(row(&c, "part:file: a/f.txt").unwrap().value, "file");

    // Enter changes the text where it is kept; x removes it from every thread.
    let text = |text: &str| format!("part:{}", PromptParts::text_source(text));
    select(&mut c, &text("Answer in short"));
    press(&mut c, KeyCode::Enter);
    edit(&mut c, "Answer in short", "Answer in French");
    settle(&mut c).await;
    let everywhere = |root: &Path| KeptContext::load(root, KeptFor::Everywhere).unwrap();
    assert_eq!(everywhere(&root).texts, ["Answer in French"]);
    select(&mut c, &text("Answer in French"));
    press(&mut c, KeyCode::Char('x'));
    assert_eq!(everywhere(&root), KeptContext::default());
    assert!(row(&c, &text("Answer in French")).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn left_and_right_change_how_long_a_file_holds() {
    let root = repo();
    let (mut c, _) = controller(&root, 0);
    enter(&mut c, "/context");
    settle(&mut c).await;
    c.keep_file(Holds::Thread, "a/f.txt").unwrap();
    select(&mut c, "part:pin: a/f.txt");
    let picked = |c: &Controller| c.app.sheet.as_ref().unwrap().picked().unwrap().id;
    let kept = |kept| KeptContext::load(&root, kept).unwrap().files;
    press(&mut c, KeyCode::Left);
    assert_eq!(picked(&c), "part:pin: a/f.txt");
    press(&mut c, KeyCode::Right);
    settle(&mut c).await;
    assert_eq!(picked(&c), "part:file: a/f.txt");
    assert_eq!(kept(KeptFor::Project), ["a/f.txt"]);
    assert!(c.draft_parts.pins.is_empty());
    press(&mut c, KeyCode::Right);
    settle(&mut c).await;
    // Another project needs the whole path.
    let whole = root.join("a/f.txt").display().to_string();
    assert_eq!(picked(&c), format!("part:file: {whole}"));
    assert_eq!(kept(KeptFor::Everywhere), [whole]);
    assert!(kept(KeptFor::Project).is_empty());
    for _ in 0..2 {
        press(&mut c, KeyCode::Left);
        settle(&mut c).await;
    }
    assert_eq!(picked(&c), "part:pin: a/f.txt");
    assert!(kept(KeptFor::Everywhere).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_of_an_agent_cli_has_the_same_list_without_connors_prompt() {
    let root = repo();
    let (mut c, _) = controller(&root, 0);
    enter(&mut c, "/new");
    c.open.as_mut().unwrap().header.provider = "cli:claude".to_string();
    enter(&mut c, "/context");
    assert!(
        c.reading_pack,
        "the scope context pack needs the code index"
    );
    settle(&mut c).await;
    assert!(row(&c, "parts").is_none());
    assert!(
        row(&c, "part:pack: spec").is_some(),
        "Connor's pack is sent"
    );
    assert!(row(&c, "part:pack: children").is_some());
    select(&mut c, "part:message prefix");
    press(&mut c, KeyCode::Char(' '));
    assert_eq!(row(&c, "part:message prefix").unwrap().value, "off");
    select(&mut c, "new-text");
    press(&mut c, KeyCode::Enter);
    type_text(&mut c, "Answer in short");
    hold(&mut c, "thread");
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Enter);
    edit(&mut c, "Answer in short", "Answer in French");
    press(&mut c, KeyCode::Char('x'));
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("claude hears it"), "{flash}");

    // Its conversation can be read, not changed.
    c.change_thread("test", |t| {
        t.messages.push(connor_backend::llm::Message {
            role: connor_backend::llm::Role::Assistant,
            content: vec![connor_backend::llm::ContentBlock::Text {
                text: "a reply".into(),
            }],
            raw: None,
        });
    })
    .unwrap();
    enter(&mut c, "/context");
    select(&mut c, "history");
    press(&mut c, KeyCode::Enter);
    press(&mut c, KeyCode::Enter);
    assert!(c.take_edit().is_none());
    assert_eq!(c.app.overlay.take().unwrap().lines, ["a reply"]);
}

#[test]
fn a_file_without_prompt_text_gets_empty_fields_to_fill() {
    let text = ContextLines::with_prompt("// { a note\n{ \"title\": \"A\" }\n");
    assert!(text.starts_with("// { a note\n{\n"), "{text}");
    assert!(text.contains("\"userPrefix\": \"\"") && text.contains("\"title\": \"A\""));
    assert_eq!(ContextLines::with_prompt(META), META);
}
