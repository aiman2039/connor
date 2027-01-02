//! Custom commands and `/init` through the controller. Scripted model, no terminal.

use std::path::Path;
use std::sync::Arc;

use connor_backend::agent::ThreadStore;
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::json;

use super::{INIT_TITLE, InitState};
use crate::auto::Draft;
use crate::init_preview::AutoPreview;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::transcript::Entry;
use crate::tui::{ScriptedTurn, TuiCommand};

const A_SPEC: &str = "# A\n\nOld words.\n\n```connor\ncomponent a\npurpose \"the a\"\n```\n";

fn repo() -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-setup");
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
            ".connor/commands/audit.md",
            "---\ndescription: Review a file\nargument-hint: <file>\n---\nReview $1 carefully.",
        ),
        (
            "a/.connor/commands/audit.md",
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
    dir.canonical()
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
            instance: None,
            worktree: false,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(turns))),
        max_steps: 10,
        compact_at: Some(0),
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

#[tokio::test(flavor = "multi_thread")]
async fn repository_refresh_requires_root_and_confirms_exact_preview() {
    let dir = connor_backend::scope::TestRepo::new("tui-refresh").canonical();
    let mut scoped = controller(&dir, json!([]));
    scoped.new_thread(None).unwrap();
    type_line(&mut scoped, "/init --auto --refresh");
    assert!(
        scoped
            .app
            .flash
            .as_deref()
            .unwrap_or_default()
            .contains("root thread")
    );
    let mut c = controller(&dir, json!([]));
    c.defaults.scope = ".".into();
    type_line(&mut c, "/new refresh");
    let spec = dir.join(".connor.md");
    for action in ["Drop changes", "stale", "Apply all"] {
        type_line(&mut c, "/init --auto --refresh --all");
        assert!(c.app.overlay.is_none(), "it works behind the chat");
        wait_init(&mut c).await;
        type_line(&mut c, "/init");
        assert!(
            matches!(c.init, InitState::Preview(..)),
            "{:?} {:?}",
            notices(&c),
            c.app.flash
        );
        assert!(
            c.app
                .overlay
                .as_ref()
                .unwrap()
                .lines
                .join("\n")
                .contains(".connor.md")
        );
        assert!(!spec.exists());
        if action == "stale" {
            std::fs::write(&spec, "owner edit").unwrap();
            assert!(c.write_proposal().is_err());
            assert_eq!(std::fs::read_to_string(&spec).unwrap(), "owner edit");
            assert!(!dir.join(".connor.jsonc").exists());
            std::fs::remove_file(&spec).unwrap();
            c.app.choice = None;
            c.drop_proposal();
        } else {
            c.choose(action).unwrap();
            assert_eq!(spec.exists(), action == "Apply all");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_refresh_reviews_the_model_draft_before_applying() {
    let dir = connor_backend::scope::TestRepo::new("tui-model-refresh").canonical();
    std::fs::write(
        dir.join(".connor.jsonc"),
        r#"{"title":"Root","oneLiner":"Example"}"#,
    )
    .unwrap();
    let spec = dir.join(".connor.md");
    let before = "# Owner\n\nKeep this.\n\n```connor\ncomponent .\n```\n";
    std::fs::write(&spec, before).unwrap();
    let proposal = json!({"components":[{"component":".","purpose":"Example","overview":"Example overview.","invariants":["Example invariant"],"sideEffects":"None.","notes":"- Check changes.","rules":[]}]});
    let review = reply(r#"{"issues":[]}"#);
    std::fs::write(dir.join("run.sh"), "echo hello\n").unwrap();
    let range =
        reply(r#"{"range":"run.sh:1-1","facts":"Prints hello","uncertainty":"Unknown caller"}"#);
    let mut c = controller(&dir, json!([range, reply(&proposal.to_string()), review]));
    c.defaults.scope = ".".into();
    type_line(&mut c, "/new refresh");
    type_line(&mut c, "/init --auto --refresh --max-calls 0");
    wait_init(&mut c).await;
    let plan = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(
        plan.contains("1 to fill") && plan.contains("~3 requests"),
        "{plan}"
    );
    c.choose("Run in the background").unwrap();
    assert!(c.app.overlay.is_none() && c.app.choice.is_none());
    wait_init(&mut c).await;
    type_line(&mut c, "/init");
    let shown = c.app.overlay.as_ref().map(|view| view.lines.join("\n"));
    let said = format!("{shown:?} {:?}", notices(&c));
    assert!(said.contains("model call budget exhausted"), "{said}");
    c.drop_proposal();
    c.app.choice = None;
    assert_eq!(std::fs::read_to_string(&spec).unwrap(), before);
    type_line(
        &mut c,
        "/init --auto --refresh --agent thread --max-calls 4",
    );
    wait_init(&mut c).await;
    c.choose("Run in the background").unwrap();
    wait_init(&mut c).await;
    assert!(
        notices(&c)
            .iter()
            .any(|n| n.contains("1 contract is ready to apply")),
        "{:?}",
        notices(&c)
    );
    type_line(&mut c, "/init");
    assert_eq!(std::fs::read_to_string(&spec).unwrap(), before);
    assert!(
        matches!(c.init, InitState::Preview(..)),
        "{:?} {:?}",
        notices(&c),
        c.app.flash
    );
    let diff = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(
        diff.contains("Example overview.")
            && diff.contains("3 model requests")
            && diff.contains("run.sh: no indexed definitions"),
        "{diff}"
    );
    c.choose("Apply all").unwrap();
    let saved = std::fs::read_to_string(&spec).unwrap();
    assert!(saved.contains("Example overview.") && saved.contains("<!-- connor:evidence "));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_checks_its_options_stops_and_keeps_its_preview() {
    let dir = connor_backend::scope::TestRepo::new("tui-refresh-control").canonical();
    let mut c = controller(&dir, json!([]));
    c.defaults.scope = ".".into();
    type_line(&mut c, "/new refresh");
    for bad in ["--workers 0", "--workers 17", "--workers", "--some"] {
        type_line(&mut c, &format!("/init --auto --refresh {bad}"));
        assert!(
            c.app.flash.is_some() && matches!(c.init, InitState::Idle),
            "{bad}"
        );
        c.app.input.take();
    }
    type_line(&mut c, "/init --auto --refresh --new --workers 2");
    assert!(matches!(c.init, InitState::Asking(_)), "{:?}", c.app.flash);
    type_line(&mut c, "/init --stop");
    assert!(matches!(c.init, InitState::Idle) && c.app.overlay.is_none());

    type_line(&mut c, "/init --auto --refresh --new");
    type_line(&mut c, "/new other");
    wait_init(&mut c).await;
    assert!(matches!(c.init, InitState::Preview(_)), "{:?}", notices(&c));
    type_line(&mut c, "/init --auto --refresh");
    c.choose("Apply all").unwrap();
    assert!(dir.join(".connor.md").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn esc_in_the_component_list_and_a_failed_write_keep_the_preview() {
    let root = repo();
    let mut c = controller(&root, json!([]));
    let mut draft = Draft::new(&root, true);
    draft.write("a/.connor.md", "new a\n").unwrap();
    draft.write("b/.connor.md", "new b\n").unwrap();
    c.init = InitState::Preview(AutoPreview::of_draft(draft));
    c.show_init_preview();
    c.choose("Apply one component").unwrap();
    assert_eq!(
        c.app.choice.as_ref().unwrap().title,
        "Apply which component?"
    );

    press(&mut c, KeyCode::Esc);
    let back = c.app.choice.as_ref().unwrap();
    assert!(
        back.title.starts_with("Apply these changes"),
        "{}",
        back.title
    );
    let shown = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(
        shown.contains("+new a") && shown.contains("+new b"),
        "{shown}"
    );

    // The file changed since the preview: the write fails and both changes stay.
    let spec = root.join("a/.connor.md");
    std::fs::write(&spec, "owner edit").unwrap();
    c.choose("Apply one component").unwrap();
    c.choose("a").unwrap();
    assert!(
        c.app
            .flash
            .as_deref()
            .is_some_and(|f| f.contains("changed since preview"))
    );
    assert_eq!(std::fs::read_to_string(&spec).unwrap(), "owner edit");
    std::fs::write(&spec, A_SPEC).unwrap();
    c.choose("Apply one component").unwrap();
    c.choose("a").unwrap();
    assert_eq!(std::fs::read_to_string(&spec).unwrap(), "new a\n");

    // Esc in the preview itself goes back to the chat and keeps it.
    press(&mut c, KeyCode::Esc);
    assert!(matches!(c.init, InitState::Preview(_)) && c.app.overlay.is_none());
    type_line(&mut c, "/init");
    c.choose("Drop changes").unwrap();
    assert!(matches!(c.init, InitState::Idle) && c.app.overlay.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn one_answer_applies_all_contracts_or_only_those_without_open_points() {
    for (answer, a_written) in [
        ("Apply all", true),
        ("Apply only those without open points", false),
    ] {
        let root = repo();
        let mut c = controller(&root, json!([]));
        let mut draft = Draft::new(&root, true);
        draft.write("a/.connor.md", "new a\n").unwrap();
        draft.write("b/.connor.md", "new b\n").unwrap();
        c.init = InitState::Preview(AutoPreview::of_draft(draft).with_open("a"));
        c.poll_init();
        assert!(c.app.init_run.is_some_and(|run| run.ready == Some(2)));
        type_line(&mut c, "/init");
        let first = c.app.overlay.as_ref().unwrap().lines[0].clone();
        assert_eq!(first, "2 contracts are ready to apply, 1 with open points.");
        c.choose(answer).unwrap();
        let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
        assert_eq!(read("a/.connor.md") == "new a\n", a_written, "{answer}");
        assert_eq!(read("b/.connor.md"), "new b\n");
        assert!(matches!(c.init, InitState::Idle) && c.app.init_run.is_none());
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_apply_of_all_changes_keeps_what_is_not_written() {
    use std::os::unix::fs::PermissionsExt;
    let root = repo();
    let mut c = controller(&root, json!([]));
    let (a, b) = (root.join("a/.connor.md"), root.join("b/.connor.md"));
    let mut draft = Draft::new(&root, true);
    draft.write("a/.connor.md", "new a\n").unwrap();
    draft.write("b/.connor.md", "new b\n").unwrap();
    c.init = InitState::Preview(AutoPreview::of_draft(draft));
    c.show_init_preview();
    let flash = |c: &Controller| c.app.flash.clone().unwrap_or_default();
    let shown = |c: &Controller| c.app.overlay.as_ref().unwrap().lines.join("\n");

    // The second write fails: the first file is written, and only the second change stays.
    let mode = |mode| {
        let to = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(root.join("b"), to).unwrap();
    };
    mode(0o555);
    c.choose("Apply all").unwrap();
    mode(0o755);
    assert!(flash(&c).contains("Wrote 1 files"), "{}", flash(&c));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "new a\n");
    let view = shown(&c);
    assert!(
        !view.contains("+new a") && view.contains("+new b"),
        "{view}"
    );

    c.choose("Apply all").unwrap();
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "new b\n");
    assert!(matches!(c.init, InitState::Idle) && c.app.overlay.is_none());

    // A file that changed since the run stays, and does not stop the others.
    let mut draft = Draft::new(&root, true);
    draft.write("a/.connor.md", "newer a\n").unwrap();
    draft.write("b/.connor.md", "newer b\n").unwrap();
    std::fs::write(&a, "owner edit").unwrap();
    c.init = InitState::Preview(AutoPreview::of_draft(draft));
    c.show_init_preview();
    c.choose("Apply all").unwrap();
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "owner edit");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "newer b\n");
    let said = notices(&c).pop().unwrap();
    assert!(said.contains("stay as they are: a/.connor.md"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_component_and_a_repository_preview_wait_side_by_side() {
    let root = repo();
    let answer =
        json!({ "overview": "New words.", "invariants": [], "sideEffects": "None.", "notes": "" });
    let mut c = controller(&root, json!([reply(&answer.to_string())]));
    type_line(&mut c, "/new one");
    let mut draft = Draft::new(&root, true);
    draft.write("b/.connor.md", "new b\n").unwrap();
    c.init = InitState::Preview(AutoPreview::of_draft(draft));

    type_line(&mut c, "/init a");
    wait_init(&mut c).await;
    assert!(
        matches!(c.init, InitState::Proposed(_)),
        "{:?} {:?}",
        notices(&c),
        c.app.flash
    );
    assert!(notices(&c).iter().any(|n| n.contains("result still waits")));

    // A failed write keeps the proposal.
    let spec = root.join("a/.connor.md");
    std::fs::write(&spec, "owner edit").unwrap();
    assert!(c.write_proposal().is_err());
    assert!(matches!(c.init, InitState::Proposed(_)) && c.app.choice.is_some());
    assert_eq!(std::fs::read_to_string(&spec).unwrap(), "owner edit");
    std::fs::write(&spec, A_SPEC).unwrap();
    c.app.choice = None;

    // Each one shows again, and each one can be written.
    type_line(&mut c, "/init --auto --refresh");
    assert!(matches!(c.init, InitState::Preview(_)), "{:?}", c.app.flash);
    c.choose("Apply all").unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("b/.connor.md")).unwrap(),
        "new b\n"
    );
    type_line(&mut c, "/init a");
    assert!(
        matches!(c.init, InitState::Proposed(_)),
        "{:?}",
        c.app.flash
    );
    c.choose("Write it").unwrap();
    assert!(
        std::fs::read_to_string(&spec)
            .unwrap()
            .contains("New words.")
    );
    assert!(matches!(c.init, InitState::Idle) && c.init_aside.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_run_of_the_old_thread_starts_while_a_new_one_is_set_up() {
    let dir = connor_backend::scope::TestRepo::new("tui-starting").canonical();
    git_repo(&dir);
    let mut c = controller(&dir, json!([]));
    c.defaults.scope = ".".into();
    type_line(&mut c, "/new old");
    let old = c.open.as_ref().unwrap().header.id.clone();
    c.defaults.worktree = true;
    type_line(&mut c, "/new next");
    assert!(c.starting.is_some(), "{:?}", c.app.flash);
    type_line(&mut c, "!git status");
    assert!(!c.app.status.running, "the old thread must not run");
    assert!(!users(&c).iter().any(|u| u.starts_with("! ")));
    c.app.input.take();
    for _ in 0..500 {
        c.drain();
        if c.starting.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let open = c.open.as_ref().unwrap();
    assert_ne!(open.header.id, old);
    assert_eq!(open.header.goal, "next");
}

fn git_repo(dir: &Path) {
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    ] {
        let ok = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .status();
        assert!(ok.unwrap().success());
    }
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
        if !matches!(c.init, InitState::Asking(_)) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        !matches!(c.init, InitState::Asking(_)),
        "/init did not finish"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_commands_show_in_the_popup_and_help_and_send_the_prompt() {
    let root = repo();
    let mut c = controller(&root, json!([reply("reviewed")]));

    // The popup lists custom commands of the scope (`a` wins over the root file).
    type_text(&mut c, "/aud");
    let rows = c.app.menu_rows();
    assert!(
        rows.iter().any(
            |r| format!("{r:?}").contains("/audit") && format!("{r:?}").contains("Review in a")
        ),
        "{rows:?}"
    );
    c.app.input.take();

    // `/help` lists them and the skipped file; `/help audit` shows the template.
    type_line(&mut c, "/help");
    let help = c.app.overlay.take().unwrap().lines.join("\n");
    for want in [
        "Custom (.connor/commands)",
        "/audit <file>",
        "Review in a",
        "`/help` is a built-in command",
        "/init",
    ] {
        assert!(help.contains(want), "missing `{want}` in:\n{help}");
    }
    type_line(&mut c, "/help audit");
    let one = c.app.overlay.take().unwrap().lines.join("\n");
    assert!(one.contains("a/.connor/commands/audit.md"), "{one}");
    assert!(one.contains("Review $1 inside a."), "{one}");

    // Enter sends the expanded prompt as the user message.
    type_line(&mut c, "/audit src/lib.rs \"with care\"");
    assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
    assert_eq!(
        users(&c),
        ["Review src/lib.rs inside a. All: src/lib.rs \"with care\""]
    );
    assert!(
        notices(&c)
            .iter()
            .any(|n| n == "/audit (custom command from a/.connor/commands/audit.md)")
    );
    settle(&mut c).await;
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
}

#[tokio::test(flavor = "multi_thread")]
async fn init_refresh_shows_a_diff_and_writes_only_when_told() {
    let root = repo();
    let answer = json!({ "overview": "A does a things.", "invariants": [], "sideEffects": "None.", "notes": "- Keep it small." })
        .to_string();
    let mut c = controller(&root, json!([reply(&answer), reply(&answer)]));

    // Without a thread the model of the next one answers. Dropping the proposal leaves the
    // file.
    type_line(&mut c, "/init");
    assert!(c.open.is_none());
    wait_init(&mut c).await;
    let view = c.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, INIT_TITLE);
    let text = view.lines.join("\n");
    for want in ["-Old words.", "+A does a things."] {
        assert!(text.contains(want), "missing `{want}` in:\n{text}");
    }
    c.choose("Drop it").unwrap();
    assert!(c.app.overlay.is_none());
    assert_eq!(
        std::fs::read_to_string(root.join("a/.connor.md")).unwrap(),
        A_SPEC
    );

    // Writing it.
    type_line(&mut c, "/init");
    wait_init(&mut c).await;
    c.choose("Write it").unwrap();
    assert!(c.app.overlay.is_none());
    let written = std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert!(
        written.starts_with("# A\n\n## Overview\n\nA does a things.\n"),
        "{written}"
    );
    assert!(
        written.ends_with(
            "## Notes for agents\n\n- Keep it small.\n\n```connor\ncomponent a\npurpose \"the a\"\n```\n"
        ),
        "{written}"
    );
    assert!(
        notices(&c)
            .iter()
            .any(|n| n == "/init wrote `a/.connor.md`")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_init_proposal_takes_no_keys_and_waits_for_the_next_init() {
    let root = repo();
    let answer = json!({ "overview": "A does a things.", "invariants": [], "sideEffects": "None.", "notes": "- Keep it small." })
        .to_string();
    let mut c = controller(&root, json!([reply(&answer), reply("hello back")]));
    type_line(&mut c, "/new spec work");
    type_line(&mut c, "/init");
    // The user closes the window and writes a message; the proposal arrives meanwhile.
    press(&mut c, KeyCode::Esc);
    type_text(&mut c, "hel");
    wait_init(&mut c).await;
    assert!(c.app.choice.is_none() && c.app.overlay.is_none());
    assert!(
        notices(&c)
            .iter()
            .any(|n| n.contains("/init has a proposal")),
        "{:?}",
        notices(&c)
    );
    type_text(&mut c, "lo");
    press(&mut c, KeyCode::Enter);
    settle(&mut c).await;
    assert_eq!(users(&c), ["hello"]);
    let spec = || std::fs::read_to_string(root.join("a/.connor.md")).unwrap();
    assert_eq!(spec(), A_SPEC);

    // The same `/init` shows it without another ask of the model.
    type_line(&mut c, "/init");
    let view = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(view.contains("+A does a things."), "{view}");
    c.choose("Write it").unwrap();
    assert!(spec().contains("A does a things."));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_init_that_ends_leaves_another_window_open() {
    let root = repo();
    let mut c = controller(&root, json!([reply("not json")]));
    type_line(&mut c, "/new spec work");
    type_line(&mut c, "/init");
    press(&mut c, KeyCode::Esc);
    type_line(&mut c, "/help");
    wait_init(&mut c).await;
    assert!(c.app.choice.is_none());
    let title = c.app.overlay.as_ref().map(|o| o.title.clone());
    assert!(title.is_some_and(|t| t != INIT_TITLE), "help stays open");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_goes_on_hidden_and_takes_pause_workers_and_stop() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::sync::Arc;

    use crate::analysis::Workers;
    use crate::init_run::{Group, RunProgress, Shared, tests::control};
    use crate::tui::view::render::Render;

    let dir = connor_backend::scope::TestRepo::new("tui-init-run").canonical();
    let mut c = controller(&dir, json!([]));
    let progress = Shared::new(RunProgress::sample(
        3,
        40,
        std::time::Duration::from_secs(60),
    ));
    let (tx, result) = std::sync::mpsc::channel();
    let (_stop, lifetime) = tokio::sync::watch::channel(());
    c.init = InitState::Asking(super::InitTask {
        result,
        preview: Some(lifetime),
        text: "Starting…".into(),
        runs_on: "claude".into(),
        run: None,
    });
    c.poll_init();
    assert!(c.app.init_run.is_none() && c.app.overlay.is_none());
    let hold = control(progress.clone(), Arc::new(Workers::changeable(8)), &dir);
    tx.send(Ok(super::InitDone::Started(hold))).unwrap();
    c.poll_init();
    assert!(c.app.init_run.is_some(), "the line above the message");
    assert!(c.app.overlay.is_none(), "a run takes no keys by itself");
    let screen = |c: &Controller, width| {
        let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
        terminal.draw(|f| Render::draw(f, &c.app)).unwrap();
        terminal.backend().to_string()
    };
    assert!(screen(&c, 100).contains("Init 0 of ~40 requests"));

    // Plain /init shows the run that goes on.
    type_line(&mut c, "/init");
    assert!(c.app.overlay.as_ref().unwrap().init_run.is_some());
    for width in [60, 120] {
        let shown = screen(&c, width);
        for part in [
            "Running",
            "0 of ~40",
            "Waiting  3",
            "Space pause",
            "Esc to chat",
        ] {
            assert!(shown.contains(part), "no {part}:\n{shown}");
        }
    }
    let press = |c: &mut Controller, key| {
        c.init_run_event(&Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
    };
    assert!(press(&mut c, KeyCode::Char('+')) && press(&mut c, KeyCode::Char(' ')));
    assert!(progress.lock().paused());
    assert_eq!(progress.lock().workers, 9);
    press(&mut c, KeyCode::Char('/'));
    c.choose("Go on").unwrap();
    assert!(!progress.lock().paused());
    assert!(c.app.choice.is_none() && c.app.overlay.is_some());

    // One component: a note, then apply and skip.
    std::fs::create_dir_all(dir.join("c0")).unwrap();
    progress.lock().ready("c0");
    c.poll_init();
    press(&mut c, KeyCode::Enter);
    c.choose("Try again with a note").unwrap();
    assert!(c.app.sheet.is_some() && c.app.overlay.is_none());
    c.app.sheet.as_mut().unwrap().query = Some("say once".into());
    c.run_ask().unwrap();
    assert!(c.app.overlay.as_ref().unwrap().init_run.is_some(), "back");
    let note = |run: &RunProgress| run.row("c0").unwrap().note.clone();
    assert_eq!(note(&progress.lock()).as_deref(), Some("say once"));
    assert_eq!(progress.lock().group("c0"), Group::Waiting);
    progress.lock().ready("c0");
    c.poll_init();
    press(&mut c, KeyCode::Enter);
    c.choose("Apply it now").unwrap();
    assert!(dir.join("c0/.connor.md").exists());
    press(&mut c, KeyCode::Down);
    press(&mut c, KeyCode::Up);
    press(&mut c, KeyCode::Enter);
    c.choose("Show its details").unwrap();
    assert!(screen(&c, 60).contains("read"));
    press(&mut c, KeyCode::Esc);

    // Limits; a wrong one keeps the question open.
    for (option, words, ok) in [
        ("Limit the requests", "many", false),
        ("Limit the requests", "200", true),
        ("Limit the cost", "$40", true),
        ("Change the model", "openai/other-model", true),
    ] {
        press(&mut c, KeyCode::Char('/'));
        c.choose(option).unwrap();
        c.app.sheet.as_mut().unwrap().query = Some(words.into());
        assert_eq!(c.run_ask().is_ok(), ok, "{option} {words}");
        if !ok {
            let under = c.app.sheet.take().unwrap().ask.unwrap().under;
            c.app.overlay = under.map(|view| *view);
        }
    }
    c.poll_init();
    assert!(screen(&c, 120).contains("other-model"));
    assert_eq!(progress.lock().max_calls, Some(200));
    assert_eq!(progress.lock().max_cost, Some(40_000_000));

    press(&mut c, KeyCode::Char('/'));
    c.choose("Stop the run").unwrap();
    assert!(
        notices(&c)
            .iter()
            .any(|n| n.contains("The applied contract stays"))
    );
    assert!(matches!(c.init, InitState::Idle));
    assert!(c.app.overlay.is_none() && c.app.init_run.is_none());
}
