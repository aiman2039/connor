//! Custom commands and `/init` through the controller. Scripted model, no terminal.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use connor_backend::agent::ThreadStore;
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use super::INIT_TITLE;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::state::PopupItem;
use crate::tui::transcript::Entry;
use crate::tui::{ScriptedTurn, TuiCommand};

const A_SPEC: &str = "# A\n\nOld words.\n\n```connor\ncomponent a\npurpose \"the a\"\n```\n";

fn repo() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "connor-tui-setup-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let files: &[(&str, &str)] = &[
        (
            ".connor.jsonc",
            r#"{ "title": "Root", "oneLiner": "the root" }"#,
        ),
        (
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "the a" }"#,
        ),
        ("a/.connor.md", A_SPEC),
        ("a/src/lib.rs", "pub fn a() {}\n"),
        (
            "b/.connor.jsonc",
            r#"{ "title": "B", "oneLiner": "the b" }"#,
        ),
        (
            ".connor/commands/review.md",
            "---\ndescription: Review a file\nargument-hint: <file>\n---\nReview $1 carefully.",
        ),
        (
            "a/.connor/commands/review.md",
            "---\ndescription: Review in a\nargument-hint: <file>\n---\nReview $1 inside a. All: $ARGUMENTS",
        ),
        (
            ".connor/commands/in-b.md",
            "---\ndescription: Work in b\nscope: b\nmodel: anthropic/other-model\n---\nDo $ARGUMENTS in b.",
        ),
        (".connor/commands/help.md", "shadows a built-in"),
    ];
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir.canonicalize().unwrap()
}

fn controller(root: &Path, turns: serde_json::Value) -> Controller {
    let turns: Vec<ScriptedTurn> = serde_json::from_value(turns).unwrap();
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

fn reply(text: &str) -> serde_json::Value {
    json!({ "content": [{ "type": "text", "text": text }], "stop": "end_turn" })
}

fn press(c: &mut Controller, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    if let Some(action) = KeyMap::action(c.app.key_context(), key) {
        c.dispatch(action);
    }
}

fn type_text(c: &mut Controller, text: &str) {
    for ch in text.chars() {
        press(c, KeyCode::Char(ch));
    }
}

fn type_line(c: &mut Controller, line: &str) {
    c.app.overlay = None;
    type_text(c, line);
    // A line without a space may still show the popup; Esc closes it first.
    if !line.contains(' ') {
        press(c, KeyCode::Esc);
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

fn users(c: &Controller) -> Vec<String> {
    c.app
        .transcript
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::User(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

async fn settle(c: &mut Controller) {
    while c.app.status.running {
        assert!(c.next().await, "bridge closed during a run");
    }
}

/// Waits for the background `/init` task.
async fn wait_init(c: &mut Controller) {
    for _ in 0..500 {
        c.drain();
        if c.init.is_none() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(c.init.is_none(), "/init did not finish");
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_commands_show_in_the_popup_and_help_and_send_the_prompt() {
    let root = repo();
    let mut c = controller(&root, json!([reply("reviewed")]));

    // The popup lists custom commands of the scope (`a` wins over the root file).
    type_text(&mut c, "/rev");
    let rows: Vec<(String, String)> = c
        .app
        .popup_matches()
        .iter()
        .map(|item| (item.name().to_string(), item.summary()))
        .collect();
    assert!(
        rows.contains(&("review".to_string(), "(custom) Review in a".to_string())),
        "{rows:?}"
    );
    assert!(
        c.app
            .popup_matches()
            .iter()
            .any(|i| matches!(i, PopupItem::Custom(cmd) if cmd.usage() == "/review <file>"))
    );
    c.app.input.take();

    // `/help` lists them and the skipped file; `/help review` shows the template.
    type_line(&mut c, "/help");
    let help = c.app.overlay.take().unwrap().lines.join("\n");
    for want in [
        "Custom (.connor/commands)",
        "/review <file>",
        "Review in a",
        "`/help` is a built-in command",
        "/init [component]",
    ] {
        assert!(help.contains(want), "missing `{want}` in:\n{help}");
    }
    type_line(&mut c, "/help review");
    let one = c.app.overlay.take().unwrap().lines.join("\n");
    assert!(one.contains("a/.connor/commands/review.md"), "{one}");
    assert!(one.contains("Review $1 inside a."), "{one}");

    // Enter sends the expanded prompt as the user message.
    type_line(&mut c, "/review src/lib.rs \"with care\"");
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    assert_eq!(
        users(&c),
        ["Review src/lib.rs inside a. All: src/lib.rs \"with care\""]
    );
    assert!(
        notices(&c)
            .iter()
            .any(|n| n == "/review (custom command from a/.connor/commands/review.md)")
    );
    settle(&mut c).await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_scope_starts_a_thread_there_and_model_switches_it() {
    let root = repo();
    let mut c = controller(&root, json!([reply("done in b")]));
    type_line(&mut c, "/in-b fix the build");
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    let id = c.app.status.thread_id.clone().unwrap();
    let store = ThreadStore::new(&root);
    let (header, thread, _) = store.load(&id).unwrap();
    assert_eq!(thread.scope, "b");
    assert_eq!(header.model, "other-model");
    let all = notices(&c).join("\n");
    for want in [
        "`/in-b` runs in a new thread scoped to `b`",
        "`/in-b` set the model to anthropic/other-model",
    ] {
        assert!(all.contains(want), "missing `{want}` in:\n{all}");
    }
    assert_eq!(users(&c), ["Do fix the build in b."]);
    settle(&mut c).await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn init_writes_a_missing_spec_without_asking_the_model() {
    let root = repo();
    let mut c = controller(&root, json!([]));
    type_line(&mut c, "/init b");
    assert_eq!(
        c.app.overlay.as_ref().map(|o| o.title.as_str()),
        Some(INIT_TITLE)
    );
    wait_init(&mut c).await;
    let written = std::fs::read_to_string(root.join("b/.connor.md")).unwrap();
    assert_eq!(
        written,
        "# B\n\nthe b\n\n```connor\ncomponent b\npurpose \"the b\"\n```\n"
    );
    let view = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(view.contains("Wrote `b/.connor.md`"), "{view}");
    assert!(
        notices(&c)
            .iter()
            .any(|n| n.contains("/init wrote `b/.connor.md`"))
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread")]
async fn init_refresh_shows_a_diff_and_writes_only_on_y() {
    let root = repo();
    let answer = json!({ "before": "# A\n\nA does a things.\n\n## Notes for agents\n\n- Keep it small.", "after": "" })
        .to_string();
    let mut c = controller(&root, json!([reply(&answer), reply(&answer)]));

    // Without a thread there is no model to ask.
    type_line(&mut c, "/init");
    assert!(
        c.app
            .flash
            .as_deref()
            .is_some_and(|f| f.contains("open or start a thread")),
        "{:?}",
        c.app.flash
    );
    c.app.input.take();
    type_line(&mut c, "/new spec work");

    // n drops the proposal; the file stays.
    type_line(&mut c, "/init");
    wait_init(&mut c).await;
    let view = c.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, INIT_TITLE);
    let text = view.lines.join("\n");
    for want in ["y writes it", "-Old words.", "+A does a things."] {
        assert!(text.contains(want), "missing `{want}` in:\n{text}");
    }
    press(&mut c, KeyCode::Char('n'));
    assert!(c.app.overlay.is_none());
    assert_eq!(
        std::fs::read_to_string(root.join("a/.connor.md")).unwrap(),
        A_SPEC
    );

    // y writes it.
    type_line(&mut c, "/init");
    wait_init(&mut c).await;
    press(&mut c, KeyCode::Char('y'));
    assert!(c.app.overlay.is_none());
    let written = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert_eq!(
        written,
        "# A\n\nA does a things.\n\n## Notes for agents\n\n- Keep it small.\n\n```connor\ncomponent a\npurpose \"the a\"\n```\n"
    );
    assert!(
        notices(&c)
            .iter()
            .any(|n| n == "/init wrote `a/.connor.md`")
    );
    let _ = std::fs::remove_dir_all(&root);
}
