//! `/requests`, `/check` and `/scope` through the controller. No model, no terminal.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::{
    ChangeRequest, NewRequest, RequestState, RequestStatus, RequestStore, ThreadStore,
};
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::tui::TuiCommand;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::state::PickKind;
use crate::tui::transcript::Entry;

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-connor");
    std::fs::create_dir_all(dir.join("a/x")).unwrap();
    std::fs::write(dir.join(".connor.jsonc"), r#"{ "oneLiner": "the root" }"#).unwrap();
    std::fs::write(dir.join("a/.connor.jsonc"), r#"{ "oneLiner": "the a" }"#).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("b/.connor.jsonc"), "{}").unwrap();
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

fn type_line(c: &mut Controller, line: &str) {
    for ch in line.chars() {
        press(c, KeyCode::Char(ch));
    }
    press(c, KeyCode::Enter);
}

fn file_request(root: &Path, component: &str, title: &str) -> ChangeRequest {
    let request = ChangeRequest::open(NewRequest {
        from_thread: "t0",
        from_scope: "a",
        component,
        title,
        details: "because",
    });
    RequestStore::new(root).save(&request).unwrap();
    request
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

#[tokio::test(flavor = "multi_thread")]
async fn requests_are_answered_from_the_menu_of_each() {
    let root = repo();
    let mut c = controller(&root);
    let first = file_request(&root, "b", "Add y to b\nmore");
    let second = file_request(&root, "a", "Fix a");

    type_line(&mut c, "/requests");
    let view = c.app.overlay.as_ref().unwrap();
    let text = view.lines.join("\n");
    assert!(text.contains("2 open"), "{text}");
    assert!(text.contains("b  Add y to b"), "{text}");
    assert!(
        !text.contains("more"),
        "only the first line of a title: {text}"
    );
    assert!(text.contains(&format!("id {}", first.id)), "{text}");
    let picker = view.picker.as_ref().unwrap();
    assert_eq!(picker.kind, PickKind::Requests);
    assert_eq!(picker.items.len(), 2);

    // Pick the `b` request (order is newest first; equal times sort by id).
    let at_b = picker.items.iter().position(|i| i.id == first.id).unwrap();
    for _ in 0..at_b {
        press(&mut c, KeyCode::Down);
    }
    press(&mut c, KeyCode::Enter);
    c.choose("Dismiss it").unwrap();
    let store = RequestStore::new(&root);
    assert_eq!(
        store.load(&first.id).unwrap().status(),
        RequestStatus::Dismissed
    );
    let picker = c.app.overlay.as_ref().unwrap().picker.as_ref().unwrap();
    assert_eq!(picker.items.len(), 1, "the list refreshes");

    press(&mut c, KeyCode::Enter);
    c.choose("Start a thread for it").unwrap();
    assert!(c.app.overlay.is_none());
    let accepted = store.load(&second.id).unwrap();
    assert_eq!(accepted.status(), RequestStatus::Accepted);
    let RequestState::Accepted { thread_id, .. } = accepted.state else {
        return;
    };
    assert_eq!(c.app.status.thread_id.as_deref(), Some(thread_id.as_str()));
    assert_eq!(c.app.status.scope, "a");
    let (header, _, _) = ThreadStore::new(&root).load(&thread_id).unwrap();
    assert_eq!(header.goal, "Fix a");
    assert!(notices(&c).iter().any(|n| n.contains("scoped to `a`")));

    type_line(&mut c, "/requests");
    assert_eq!(
        c.app.overlay.as_ref().unwrap().lines,
        ["No open change requests."]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_subcommands_accept_dismiss_and_report_errors() {
    let root = repo();
    let mut c = controller(&root);
    let r = file_request(&root, "b", "Add y");
    type_line(&mut c, &format!("/requests dismiss {}", r.id));
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    assert!(notices(&c).iter().any(|n| n.contains("dismissed")));
    type_line(&mut c, &format!("/requests accept {}", r.id));
    assert!(
        c.app.flash.as_deref().unwrap_or("").contains("not open"),
        "{:?}",
        c.app.flash
    );
    assert_eq!(c.app.input.text(), format!("/requests accept {}", r.id));
    c.app.input.take();
    type_line(&mut c, "/requests accept");
    assert_eq!(c.app.flash.as_deref(), Some("needs <id>"));
    c.app.input.take();
    type_line(&mut c, "/requests open x");
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap()
            .starts_with("unknown `/requests open`")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn check_runs_in_the_background_and_enter_shows_the_code() {
    let root = repo();
    std::fs::write(root.join("a/.connor.jsonc"), "{\n  broken\n").unwrap();
    std::fs::write(root.join("b/.connor.jsonc"), "{ broken").unwrap();
    let mut c = controller(&root);
    type_line(&mut c, "/check");
    let view = c.app.overlay.as_ref().unwrap();
    assert!(
        view.lines[0].contains("Running connor check"),
        "{:?}",
        view.lines
    );
    assert!(view.lines[0].contains("`a/x`"), "{:?}", view.lines);
    assert!(
        c.connor_command_line("/check")
            .unwrap_err()
            .contains("already running")
    );
    for _ in 0..600 {
        c.drain();
        if c.check.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let view = c.app.overlay.as_ref().unwrap();
    let text = view.lines.join("\n");
    assert!(text.contains("component `a`"), "{text}");
    assert!(text.contains("a/.connor.jsonc"), "{text}");
    assert!(
        !text.contains("b/.connor.jsonc"),
        "only the scope's component: {text}"
    );
    let picker = view.picker.as_ref().unwrap();
    assert_eq!(picker.kind, PickKind::Findings);
    assert!(picker.items[0].id.starts_with("a/.connor.jsonc:"));

    press(&mut c, KeyCode::Enter);
    let snippet = c.app.overlay.as_ref().unwrap();
    assert!(
        snippet.title.starts_with("a/.connor.jsonc:"),
        "{}",
        snippet.title
    );
    assert!(
        snippet.lines.iter().any(|l| l.contains("broken")),
        "{:?}",
        snippet.lines
    );

    // Esc goes back to the list, then closes it.
    press(&mut c, KeyCode::Esc);
    assert_eq!(c.app.overlay.as_ref().unwrap().lines.join("\n"), text);
    press(&mut c, KeyCode::Esc);
    assert!(c.app.overlay.is_none());
    type_line(&mut c, "/check nope");
    for _ in 0..600 {
        c.drain();
        if c.check.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(c.app.overlay.is_none());
    assert!(
        notices(&c).iter().any(|n| n.contains("component `nope`")),
        "{:?}",
        notices(&c)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scope_shows_grants_and_revoke_narrows_the_scope() {
    let root = repo();
    let mut c = controller(&root);
    // Without a thread: the scope of the next one. There is nothing to take back yet.
    type_line(&mut c, "/scope");
    let text = c.app.overlay.take().unwrap().lines.join("\n");
    assert!(text.contains("Scope: a/x"), "{text}");
    type_line(&mut c, "/scope revoke 1");
    let flash = c.app.flash.clone().unwrap();
    assert!(flash.contains("thread"), "{flash}");
    c.app.input.take();
    c.new_thread(None).unwrap();
    {
        let open = c.open.as_mut().unwrap();
        let thread = open.run.thread_mut().unwrap();
        connor_backend::agent::GrantHelpers::revoke(
            thread,
            connor_backend::agent::GrantKind::Path,
            "none",
        )
        .unwrap_err();
        thread.base_scope = Some("a/x".into());
        thread.scope = ".".into();
        thread.scope_grants.insert("b".into());
        thread
            .allowed_commands
            .insert(vec!["make".into(), "test".into()]);
    }
    type_line(&mut c, "/scope");
    let text = c.app.overlay.as_ref().unwrap().lines.join("\n");
    for want in [
        "Scope: .",
        "started as `a/x`",
        "the root",
        "every file in the repo",
        " 1. path         b",
        " 2. command      make test",
    ] {
        assert!(text.contains(want), "missing `{want}` in:\n{text}");
    }
    press(&mut c, KeyCode::Esc);

    type_line(&mut c, "/scope revoke 1");
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.starts_with("revoked path `b`"), "{flash}");
    assert_eq!(c.app.status.scope, "a/x");
    let text = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(text.contains("the a"), "{text}");
    assert!(text.contains(" 1. command      make test"), "{text}");
    press(&mut c, KeyCode::Esc);

    type_line(&mut c, "/scope revoke make test");
    let id = c.app.status.thread_id.clone().unwrap();
    let (_, saved, _) = ThreadStore::new(&root).load(&id).unwrap();
    assert_eq!(saved.scope, "a/x");
    assert!(saved.allowed_commands.is_empty() && saved.scope_grants.is_empty());
    press(&mut c, KeyCode::Esc);

    type_line(&mut c, "/scope revoke 7");
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap()
            .contains("no remembered approval")
    );
    c.app.input.take();
    type_line(&mut c, "/scope widen b");
    assert!(c.app.flash.as_deref().unwrap().contains("allow always"));
}
