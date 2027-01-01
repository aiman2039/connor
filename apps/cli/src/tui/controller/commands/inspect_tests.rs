//! `/mcp`, `/hooks`, `/spec`, `/components`, `/feedback`, `/goal` and `/rename` through
//! the controller. No model, no terminal.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::ThreadStore;
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::tui::TuiCommand;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::state::PickKind;
use crate::tui::system::external::EditTarget;
use crate::tui::trace::Inspector;
use crate::tui::transcript::Entry;
use crate::tui::view::render::Render;

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-inspect");
    std::fs::create_dir_all(dir.join("a/x")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    let root_meta = serde_json::json!({ "title": "Root", "oneLiner": "the root",
        "hooks": [ { "event": "pre_tool", "command": ["true"], "tools": ["write_file"] } ],
        "mcp": { "docs": { "command": ["/nonexistent/docs-mcp"], "tools": ["search"] } } });
    std::fs::write(dir.join(".connor.jsonc"), root_meta.to_string()).unwrap();
    std::fs::write(
        dir.join("a/.connor.jsonc"),
        r#"{ "title": "A", "oneLiner": "the a" }"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("a/.connor.md"),
        "# A\n\nNotes for people.\n\n```connor\ncomponent a\npurpose \"the a\"\n```\n",
    )
    .unwrap();
    std::fs::write(dir.join("b/.connor.jsonc"), r#"{ "title": "B" }"#).unwrap();
    dir.canonical()
}

fn controller(root: &Path) -> Controller {
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a/x".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(Vec::new()))),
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

/// Types a line in the input, as a user would after closing any open view.
fn type_line(c: &mut Controller, line: &str) {
    c.app.overlay = None;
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

fn overlay_text(c: &Controller) -> String {
    c.app.overlay.as_ref().unwrap().lines.join("\n")
}

fn open_thread(c: &mut Controller) -> String {
    type_line(c, "/new first goal");
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    c.app.status.thread_id.clone().unwrap()
}

/// The file with the recorded calls of a thread.
fn trace_file(root: &Path, id: &str) -> std::path::PathBuf {
    connor_backend::scope::UserState::dir(root)
        .join("threads")
        .join(format!("{id}.trace.ndjson"))
}

fn inspector(c: &mut Controller) -> &mut Inspector {
    c.app.overlay.as_mut().unwrap().trace.as_mut().unwrap()
}

fn screen(c: &Controller, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
    terminal.draw(|f| Render::draw(f, &c.app)).unwrap();
    let buffer = terminal.backend().buffer();
    let row = |y| -> String { (0..width).map(|x| buffer[(x, y)].symbol()).collect() };
    (0..24).map(row).collect::<Vec<_>>().join("\n")
}

/// Sends keys to the inspector and draws after each, as the terminal does.
fn trace_keys(c: &mut Controller, width: u16, codes: &[KeyCode]) -> String {
    for code in codes {
        let key = Event::Key(KeyEvent::new(*code, KeyModifiers::NONE));
        assert!(inspector(c).handle(&key), "{code:?} was not taken");
        screen(c, width);
    }
    screen(c, width)
}

/// Types a search and keeps it with Enter.
fn search(c: &mut Controller, width: u16, text: &str) -> String {
    trace_keys(c, width, &[KeyCode::Char('/')]);
    inspector(c).handle(&Event::Paste(text.into()));
    trace_keys(c, width, &[KeyCode::Enter])
}

/// Adds one more recorded call to the open thread.
fn record(c: &Controller, call: &serde_json::Value) {
    use std::io::Write as _;
    let id = c.app.status.thread_id.as_deref().unwrap();
    let path = trace_file(&c.root, id);
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    write!(file, "\n{call}").unwrap();
}

/// A thread with two calls: the user's text, then a long tool result.
fn traced(root: &Path) -> Controller {
    let mut c = controller(root);
    let id = open_thread(&mut c);
    let numbered = |word: &str, count: usize| {
        let lines: Vec<_> = (1..=count).map(|n| format!("{word} {n}")).collect();
        lines.join("\n")
    };
    let system = numbered("rule", 60);
    let file = numbered("code", 80);
    let records = [
        serde_json::json!({ "at": 50_531, "model": "m1", "system": system,
            "input": [[{ "type": "text", "text": "fix the login" }]],
            "output": [{ "type": "tool_use", "id": "c1", "name": "read_file",
                "input": { "path": "src/auth.rs" } }] }),
        serde_json::json!({ "at": 50_532, "model": "m1", "system": system,
            "input": [[{ "type": "tool_result", "tool_use_id": "c1", "content": file,
                "is_error": false }]],
            "output": [{ "type": "tool_use", "id": "c2", "name": "edit_file",
                "input": { "path": "src/auth.rs" } }] }),
    ];
    let lines = records.map(|r| r.to_string()).join("\n");
    std::fs::write(trace_file(root, &id), lines).unwrap();
    type_line(&mut c, "/trace");
    screen(&c, 110);
    c
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_opens_one_section_and_shows_what_it_opened() {
    let root = repo();
    let mut c = traced(&root);
    let text = screen(&c, 110);
    for want in [
        "+ fix the login",
        "⚙ edit_file auth.rs",
        "▾ Response",
        "▸ Input · result of read_file  81 lines",
        "▸ System prompt  60 lines",
        "14:02:12 UTC · m1",
    ] {
        assert!(text.contains(want), "missing `{want}` in:\n{text}");
    }
    // Right goes to the details; Enter opens only the picked section.
    let text = trace_keys(
        &mut c,
        110,
        &[KeyCode::Right, KeyCode::Down, KeyCode::Enter],
    );
    assert!(
        text.contains("›▾ Input") && text.contains("code 1"),
        "{text}"
    );
    assert!(!inspector(&mut c).is_open(2));
    // The last section is below a long one: what it opens is still on the screen.
    let text = trace_keys(&mut c, 110, &[KeyCode::Down, KeyCode::Enter]);
    assert!(
        text.contains("›▾ System") && text.contains("rule 5"),
        "{text}"
    );
    // Folded again; Left goes back to the calls.
    let text = trace_keys(&mut c, 110, &[KeyCode::Enter, KeyCode::Left, KeyCode::Up]);
    assert!(text.contains("› 14:02:11 + fix the login"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_search_goes_to_each_match_and_opens_its_section() {
    let root = repo();
    let mut c = traced(&root);
    inspector(&mut c).handle(&Event::Key(KeyEvent::new(
        KeyCode::Char('/'),
        KeyModifiers::NONE,
    )));
    inspector(&mut c).handle(&Event::Paste("rule 55".into()));
    // The search starts at the picked call, the last one.
    let text = trace_keys(&mut c, 110, &[KeyCode::Enter]);
    assert!(
        text.contains("match 2/2") && text.contains("→ rule 55"),
        "{text}"
    );
    let text = trace_keys(&mut c, 110, &[KeyCode::Char('n')]);
    assert!(
        text.contains("match 1/2") && text.contains("→ rule 55"),
        "{text}"
    );
    assert_eq!(inspector(&mut c).selected, 0);
    // Esc goes back one step at a time: the calls, no search, then the window closes.
    trace_keys(&mut c, 110, &[KeyCode::Esc, KeyCode::Esc]);
    assert!(inspector(&mut c).query.is_empty());
    let esc = Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!inspector(&mut c).handle(&esc));
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_keeps_the_picked_call_and_pages_by_the_screen() {
    let root = repo();
    let mut c = traced(&root);
    trace_keys(&mut c, 110, &[KeyCode::Up, KeyCode::Char('r')]);
    assert_eq!(inspector(&mut c).selected, 0);
    // No call failed: the filter hides all, and the pick comes back after it.
    for want in [&[0][..], &[], &[0, 1]] {
        trace_keys(&mut c, 110, &[KeyCode::Char('f')]);
        assert_eq!(inspector(&mut c).visible, want);
    }
    assert_eq!(inspector(&mut c).selected, 0);
    let keys = [KeyCode::Down, KeyCode::Right, KeyCode::Down, KeyCode::Enter];
    trace_keys(&mut c, 110, &keys);
    let text = trace_keys(&mut c, 110, &[KeyCode::PageDown]);
    assert!(
        !text.contains("code 1 ") && text.contains("code 20"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_keeps_the_call_the_user_reads() {
    let root = repo();
    let mut c = traced(&root);
    // The newest call, never picked by hand, but its details are open.
    trace_keys(&mut c, 110, &[KeyCode::Right]);
    record(
        &c,
        &serde_json::json!({ "at": 50_533, "model": "m2", "system": "new",
            "input": [[{ "type": "text", "text": "[WIP] 日本語" }]],
            "output": [{ "type": "text", "text": "日本語".repeat(40) + "END" }] }),
    );
    trace_keys(&mut c, 110, &[KeyCode::Char('r')]);
    assert_eq!(inspector(&mut c).calls.len(), 3);
    assert_eq!(inspector(&mut c).selected, 1);
    // The user's own `[text]` is the label, and no wide text is cut off.
    let text = trace_keys(&mut c, 110, &[KeyCode::Left, KeyCode::Down]);
    assert!(inspector(&mut c).call().unwrap().label.contains("[WIP]"));
    assert!(text.contains("END"), "{text}");
    assert_eq!(text.matches('語').count(), 42, "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_keeps_the_picked_message_when_older_ones_are_compacted() {
    use connor_backend::llm::{ContentBlock, Message, Role};
    let root = repo();
    let mut c = controller(&root);
    let id = open_thread(&mut c);
    let store = ThreadStore::new(&root);
    let (_, mut thread, saved) = store.load(&id).unwrap();
    for text in ["one", "two", "three", "four", "five"] {
        thread.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            raw: None,
        });
    }
    let saved = store.save(&mut thread, saved).unwrap();
    type_line(&mut c, "/trace");
    let keys = [KeyCode::Up, KeyCode::Up, KeyCode::Right, KeyCode::Enter];
    trace_keys(&mut c, 110, &keys);
    assert!(inspector(&mut c).call().unwrap().label.contains("three"));
    let open = inspector(&mut c).is_open(0);

    thread.messages.drain(..2);
    thread.compacted_messages = 2;
    store.save(&mut thread, saved).unwrap();
    trace_keys(&mut c, 110, &[KeyCode::Char('r')]);
    assert_eq!(inspector(&mut c).calls.len(), 3);
    assert!(inspector(&mut c).call().unwrap().label.contains("three"));
    assert_eq!(inspector(&mut c).is_open(0), open);
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_search_finds_labels_times_and_models() {
    let root = repo();
    let mut c = traced(&root);
    for (query, count) in [
        ("m1", "2/2"),
        ("14:02:11", "1/1"),
        ("edit_file auth", "1/1"),
    ] {
        let text = search(&mut c, 110, query);
        assert!(text.contains(&format!("match {count}")), "{query}:\n{text}");
        // The match is in the list, so the list has the keys.
        assert!(text.contains("↑↓ call"), "{query}:\n{text}");
        trace_keys(&mut c, 110, &[KeyCode::Esc]);
        assert!(inspector(&mut c).query.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_title_keeps_the_search_and_its_count() {
    let root = repo();
    let mut c = traced(&root);
    c.app.overlay = None;
    type_line(&mut c, &format!("/goal {}", "a long goal ".repeat(12)));
    type_line(&mut c, "/trace");
    for width in [40, 60, 80, 110] {
        let text = search(&mut c, width, "rule 55");
        assert!(
            text.contains("/rule 55") && text.contains("match "),
            "{width}:\n{text}"
        );
        trace_keys(&mut c, width, &[KeyCode::Esc, KeyCode::Esc]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_folds_the_section_the_user_sees_after_a_scroll() {
    let root = repo();
    let mut c = traced(&root);
    let keys = [KeyCode::Right, KeyCode::Down, KeyCode::Enter];
    trace_keys(&mut c, 110, &keys);
    // Only text of the input is on the screen: the head says what Enter folds.
    let text = trace_keys(&mut c, 110, &[KeyCode::PageDown, KeyCode::PageDown]);
    assert!(text.contains("In Input"), "{text}");
    // At the end the title of the next section shows, and Enter opens that one.
    let text = trace_keys(&mut c, 110, &[KeyCode::End]);
    assert!(text.contains("›▸ System"), "{text}");
    let text = trace_keys(&mut c, 110, &[KeyCode::Enter]);
    assert!(text.contains("›▾ System"), "{text}");
    assert!(inspector(&mut c).is_open(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_switches_threads_with_brackets_only() {
    let root = repo();
    let mut c = traced(&root);
    type_line(&mut c, "/new second goal");
    type_line(&mut c, "/trace");
    let here = inspector(&mut c).goal().to_string();
    let keys = [KeyCode::Right, KeyCode::Left, KeyCode::Left];
    trace_keys(&mut c, 110, &keys);
    assert_eq!(inspector(&mut c).goal(), here);
    // One of the two keys has a thread to go to.
    trace_keys(&mut c, 110, &[KeyCode::Char('[')]);
    if inspector(&mut c).goal() == here {
        trace_keys(&mut c, 110, &[KeyCode::Char(']')]);
    }
    assert_ne!(inspector(&mut c).goal(), here);
    assert_eq!(inspector(&mut c).visible.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_narrow_trace_shows_the_pane_with_the_keys() {
    let root = repo();
    let mut c = traced(&root);
    let text = screen(&c, 60);
    assert!(
        text.contains("Calls 2/2") && !text.contains("Response"),
        "{text}"
    );
    let text = trace_keys(&mut c, 60, &[KeyCode::Enter]);
    assert!(
        !text.contains("Calls 2/2") && text.contains("Response"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_searches_context_and_filters_failed_calls() {
    let root = repo();
    let mut c = controller(&root);
    let id = open_thread(&mut c);
    let path = trace_file(&root, &id);
    std::fs::write(
        &path,
        concat!(
            r#"{"system":"root rules","input":[{"text":"hello"}],"output":[{"text":"ready"}]}"#,
            "\n",
            r#"{"system":"child rules","input":[{"text":"read"}],"error":"failed"}"#,
            "\n"
        ),
    )
    .unwrap();
    type_line(&mut c, "/trace");
    let trace = c.app.overlay.as_mut().unwrap().trace.as_mut().unwrap();
    let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
    assert_eq!(trace.visible.len(), 2);
    for want in [&[0, 1][..], &[1], &[0, 1]] {
        trace.handle(&key(KeyCode::Char('f')));
        assert_eq!(trace.visible, want);
    }
    trace.handle(&key(KeyCode::Char('/')));
    trace.handle(&Event::Paste("child".into()));
    trace.handle(&key(KeyCode::Enter));
    assert_eq!(trace.visible, [1]);
    trace.handle(&key(KeyCode::Char('f')));
    trace.handle(&key(KeyCode::Char('f')));
    assert_eq!(trace.visible, [1]);
    // The chosen call stays when the filter and the search end.
    trace.handle(&key(KeyCode::Char('f')));
    trace.handle(&key(KeyCode::Left));
    trace.handle(&key(KeyCode::Up));
    trace.handle(&key(KeyCode::Char('/')));
    trace.handle(&key(KeyCode::Esc));
    assert_eq!((trace.visible.len(), trace.selected), (2, 1));
    trace.handle(&key(KeyCode::Up));
    trace.handle(&key(KeyCode::Char('/')));
    trace.handle(&Event::Paste("R".into()));
    assert_eq!((trace.visible.len(), trace.selected), (2, 0));
    ThreadStore::new(&root).remove(&id).unwrap();
    assert!(!path.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_shows_a_prompt_that_is_stored_once_in_each_call() {
    let root = repo();
    let mut c = controller(&root);
    let id = open_thread(&mut c);
    let path = connor_backend::scope::UserState::dir(&root)
        .join("threads")
        .join(format!("{id}.trace.ndjson"));
    std::fs::write(
        &path,
        concat!(
            r#"{"system":"root rules","system_sha":"a","input":[{"text":"one"}]}"#,
            "\n",
            r#"{"system_sha":"a","input":[{"text":"two"}]}"#,
            "\n"
        ),
    )
    .unwrap();
    type_line(&mut c, "/trace");
    let trace = c.app.overlay.as_ref().unwrap().trace.as_ref().unwrap();
    assert_eq!(trace.calls.len(), 2);
    for call in trace.calls.iter() {
        assert!(call.sections.iter().any(|s| s.text == "root rules"));
    }
    assert!(!trace.calls[1].changed);
}

#[tokio::test(flavor = "multi_thread")]
async fn inspector_preserves_gaps_roles_and_historical_models() {
    use connor_backend::llm::{ContentBlock, Message, Role};
    let root = repo();
    let mut c = controller(&root);
    let id = open_thread(&mut c);
    let store = ThreadStore::new(&root);
    let (_, mut thread, saved) = store.load(&id).unwrap();
    for text in ["first", "middle", "third", "queued", "tail"] {
        thread.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::Text { text: text.into() }],
            raw: None,
        });
    }
    store.save(&mut thread, saved).unwrap();
    std::fs::write(trace_file(&root, &id),concat!(
        r#"{"index":1,"end":1,"model":"past","input":[[{"text":"first"}]],"error":"failed"}"#,"\nbroken\n",
        r#"{"index":3,"end":4,"cli":true,"model":"later","input":[{"text":"third"}],"events":[{"role":"user","content":[{"text":"queued"}]}]}"#
    )).unwrap();
    type_line(&mut c, "/trace");
    let calls = &c
        .app
        .overlay
        .as_ref()
        .unwrap()
        .trace
        .as_ref()
        .unwrap()
        .calls;
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0].model, "past");
    assert!(calls[1].label.contains("middle"));
    assert!(
        calls[2]
            .sections
            .iter()
            .any(|s| s.title.starts_with("User") && s.text == "queued")
    );
    assert!(calls[3].label.contains("tail"));
}

#[tokio::test(flavor = "multi_thread")]
async fn workspace_commands_show_the_checkout() {
    let root = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/pwd");
    assert!(overlay_text(&c).contains(&c.root.display().to_string()));
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/branch");
    assert!(overlay_text(&c).contains(c.app.status.branch.as_deref().unwrap_or("No Git branch")));
}

#[tokio::test(flavor = "multi_thread")]
async fn goal_shows_and_changes_and_rename_sets_the_tree_label() {
    let root = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/goal");
    assert_eq!(c.app.flash.as_deref(), Some("`/goal` needs an open thread"));
    c.app.input.take();
    let id = open_thread(&mut c);

    type_line(&mut c, "/goal");
    assert!(
        notices(&c)
            .iter()
            .any(|n| n.starts_with("goal: first goal"))
    );
    type_line(&mut c, "/goal ship the inspect commands");
    let store = ThreadStore::new(&root);
    let (header, thread, _) = store.load(&id).unwrap();
    assert_eq!(header.goal, "ship the inspect commands");
    assert_eq!(thread.goal, "ship the inspect commands");

    type_line(&mut c, "/rename Inspect work");
    assert_eq!(
        store.header(&id).unwrap().title.as_deref(),
        Some("Inspect work")
    );
    let row = c.app.threads.iter().find(|r| r.id == id).unwrap();
    assert_eq!(row.label, "Inspect work");
    // Picked in the menu without a title: it asks for it in place, and a draft stays.
    type_line(&mut c, "/rename");
    let sheet = c.app.sheet.as_ref().unwrap();
    assert_eq!(sheet.title, "Give the thread a title for thread lists");
    assert_eq!(c.app.input.text(), "");
    press(&mut c, KeyCode::Enter);
    assert!(c.app.sheet.is_some(), "nothing written yet");
    type_line(&mut c, "Menu title");
    assert!(c.app.sheet.is_none());
    let title = store.header(&id).unwrap().title;
    assert_eq!(title.as_deref(), Some("Menu title"));
    type_line(&mut c, "/rename -");
    assert_eq!(store.header(&id).unwrap().title, None);
    let row = c.app.threads.iter().find(|r| r.id == id).unwrap();
    assert_eq!(row.label, "Ship the inspect commands");
    assert!(notices(&c).iter().any(|n| n.contains("title removed")));
}

#[tokio::test(flavor = "multi_thread")]
async fn components_overlay_starts_a_thread_in_the_picked_component() {
    let root = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/components");
    let view = c.app.overlay.as_ref().unwrap();
    let text = view.lines.join("\n");
    assert!(text.contains("3 component(s)"), "{text}");
    assert!(text.contains("the a"), "{text}");
    assert!(text.contains("no .connor.md"), "{text}");
    let picker = view.picker.as_ref().unwrap();
    assert_eq!(picker.kind, PickKind::Components);
    let ids: Vec<&str> = picker.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, [".", "a", "b"]);
    assert_eq!(picker.selected, 1, "the scope's component is selected");
    press(&mut c, KeyCode::Down);
    press(&mut c, KeyCode::Enter);
    assert!(c.app.overlay.is_none());
    assert_eq!(c.app.status.scope, "b");
    let id = c.app.status.thread_id.clone().unwrap();
    let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert_eq!(thread.scope, "b");
    assert!(notices(&c).iter().any(|n| n.contains("scoped to `b`")));
    type_line(&mut c, "/new");
    assert_eq!(c.app.status.scope, "a/x", "the default scope stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_and_mcp_list_and_restart_reports_the_failure() {
    let root = repo();
    let mut c = controller(&root);
    open_thread(&mut c);

    type_line(&mut c, "/hooks");
    let text = overlay_text(&c);
    assert!(text.contains("1 hook(s) for scope `a/x`"), "{text}");
    assert!(text.contains("pre_tool"), "{text}");
    assert!(
        text.contains("from . · timeout 30s · tools: write_file"),
        "{text}"
    );
    assert!(text.contains("has not run in this process"), "{text}");

    type_line(&mut c, "/mcp");
    let text = overlay_text(&c);
    assert!(text.contains("  docs  not started"), "{text}");
    assert!(text.contains("allowed tools: search"), "{text}");

    type_line(&mut c, "/mcp restart nope");
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap_or("")
            .contains("no MCP server `nope` (configured: docs)"),
        "{:?}",
        c.app.flash
    );
    c.app.input.take();
    type_line(&mut c, "/mcp restart docs");
    assert!(overlay_text(&c).contains("Restarting MCP server `docs`"));
    for _ in 0..300 {
        c.drain();
        if c.mcp_restart.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        notices(&c)
            .iter()
            .any(|n| n.contains("MCP server `docs` did not start")),
        "{:?}",
        notices(&c)
    );
    let text = overlay_text(&c);
    assert!(text.contains("  docs  failed"), "{text}");
    assert!(
        text.contains("error: cannot run `/nonexistent/docs-mcp`"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn spec_shows_the_scope_component_and_edit_reports_problems() {
    let root = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/spec");
    let view = c.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, "Spec · a");
    let text = view.lines.join("\n");
    assert!(text.starts_with("a/.connor.md"), "{text}");
    assert!(text.contains("Notes for people."), "{text}");
    assert!(text.contains("component a"), "{text}");

    type_line(&mut c, "/spec b");
    assert_eq!(
        c.app.flash.as_deref(),
        Some("component `b` has no `.connor.md`")
    );
    c.app.input.take();
    type_line(&mut c, "/spec zzz");
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap()
            .starts_with("no component `zzz`")
    );
    c.app.input.take();

    type_line(&mut c, "/spec edit a");
    let request = c.take_edit().unwrap();
    assert_eq!(
        request.target,
        EditTarget::Spec {
            folder: "a".to_string()
        }
    );
    assert!(request.text.contains("component a"));
    let broken = request
        .text
        .replace("purpose \"the a\"", "purpose \"the a\"\nbogus words");
    c.finish_edit(&request, Ok(broken));
    let saved = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert!(saved.contains("bogus words"));
    let last = notices(&c).last().cloned().unwrap();
    assert!(last.contains("1 problem(s)"), "{last}");
    assert!(last.contains("C0008 line 8"), "{last}");
    type_line(&mut c, "/spec");
    assert!(overlay_text(&c).contains("C0008 line 8"));
}

#[tokio::test(flavor = "multi_thread")]
async fn feedback_shows_counts_and_latest_records() {
    let root = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/feedback");
    assert!(overlay_text(&c).contains("No decisions yet"));
    let log = connor_backend::scope::UserState::dir(&root).join("feedback");
    std::fs::create_dir_all(&log).unwrap();
    let lines = [
        r#"{"v":1,"at_ms":1,"source":"agent_permission","decision":"allow_once","subject":{"kind":"command","argv":["cargo","test"]},"scope":"a","thread_id":"t1"}"#,
        r#"{"v":1,"at_ms":2,"source":"agent_permission","decision":"deny","subject":{"kind":"write","path":"b/x.rs"},"scope":"a"}"#,
        r#"{"v":1,"at_ms":3,"source":"inferred_edge","decision":"approve","subject":{"from":"a","to":"b","label":"calls"},"scope":"a"}"#,
    ];
    std::fs::write(log.join("decisions.jsonl"), lines.join("\n")).unwrap();
    type_line(&mut c, "/feedback");
    let text = overlay_text(&c);
    assert!(text.contains("3 decision(s)"), "{text}");
    assert!(
        text.contains("agent_permission   allow_once 1 · deny 1"),
        "{text}"
    );
    assert!(text.contains("command cargo test"), "{text}");
    assert!(text.contains("write b/x.rs"), "{text}");
    assert!(text.contains("a → b (calls)"), "{text}");
    assert!(text.contains("thread t1"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_mcp_and_run_show_what_the_next_thread_gets() {
    let root = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/hooks");
    let text = overlay_text(&c);
    assert!(text.contains("1 hook(s) for scope `a/x`"), "{text}");
    type_line(&mut c, "/mcp");
    let text = overlay_text(&c);
    assert!(text.contains("  docs  not started"), "{text}");
    type_line(&mut c, "/run");
    let text = overlay_text(&c);
    assert!(text.contains("Open a thread to start one"), "{text}");
    for line in ["/mcp restart docs", "/run dev", "/diff"] {
        c.app.flash = None;
        type_line(&mut c, line);
        let flash = c.app.flash.clone().unwrap_or_default();
        assert!(flash.contains("thread"), "{line}: {flash}");
        c.app.input.take();
    }
    assert!(c.open.is_none());
}
