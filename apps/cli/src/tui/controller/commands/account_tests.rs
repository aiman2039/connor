//! Account commands through the controller: the masked `/login` prompt, `/logout`,
//! `/providers`, `/archive`, `/delete`, `/terminal-setup`. Scripted model, no terminal,
//! obviously fake keys.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use connor_backend::agent::ThreadStore;
use connor_backend::llm::{ModelSettings, Provider};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::tui::TuiCommand;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::transcript::Entry;
use crate::tui::view::render::Render;

const SECRET: &str = "sk-test-123";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn repo(with_git: bool) -> connor_backend::scope::TestRepo {
    let dir = connor_backend::scope::TestRepo::new("tui-account");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
    if with_git {
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.email", "t@t"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "base"]);
    }
    dir.canonical()
}

fn controller(root: &Path, worktree: bool) -> Controller {
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: "a".into(),
            goal: "g".into(),
            settings: ModelSettings::new(Provider::Anthropic, None, "high").unwrap(),
            instance: None,
            worktree,
        },
        clients: ClientSource::Fixed(Arc::new(TuiCommand::scripted(Vec::new()))),
        max_steps: 10,
        compact_at_tokens: 0,
    })
}

fn key(c: &mut Controller, code: KeyCode) {
    if let Some(action) =
        KeyMap::action(c.app.key_context(), KeyEvent::new(code, KeyModifiers::NONE))
    {
        c.dispatch(action);
    }
}

fn type_text(c: &mut Controller, text: &str) {
    for ch in text.chars() {
        key(c, KeyCode::Char(ch));
    }
}

fn type_line(c: &mut Controller, line: &str) {
    type_text(c, line);
    key(c, KeyCode::Enter);
}

fn notices(c: &Controller) -> String {
    c.app
        .transcript
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Notice(n) => Some(n.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn screen(c: &Controller) -> String {
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    terminal.draw(|f| Render::draw(f, &c.app)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

/// Every file under `dir`, as text.
fn all_files(dir: &Path) -> String {
    let mut text = String::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return text;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            text.push_str(&all_files(&path));
        } else if let Ok(body) = std::fs::read_to_string(&path) {
            text.push_str(&body);
        }
    }
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_add_and_list_use_the_repo_file() {
    let root = repo(false);
    let mut c = controller(&root, false);
    type_line(&mut c, "/memory add use cargo nextest");
    for cmd in ["/memory", "/memory list"] {
        type_line(&mut c, cmd);
        let view = c.app.overlay.take().unwrap();
        assert!(view.lines.iter().any(|line| line == "- use cargo nextest"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn login_prompt_masks_the_key_and_keeps_it_out_of_everything() {
    let root = repo(false);
    let mut c = controller(&root, false);
    type_line(&mut c, "/new first");
    type_line(&mut c, "/login openai");
    assert!(c.app.secret.is_some(), "the masked prompt is open");
    type_text(&mut c, SECRET);
    assert_eq!(c.app.secret.as_ref().unwrap().len, SECRET.len());
    assert!(c.app.input.text().is_empty(), "the key is not in the input");
    let shown = screen(&c);
    assert!(!shown.contains(SECRET), "{shown}");
    assert!(shown.contains("•••••••••••"), "{shown}");
    assert!(shown.contains("API key for openai (hidden)"), "{shown}");
    assert!(shown.contains("never saved or logged"), "{shown}");
    // Backspace takes one character off the hidden buffer.
    key(&mut c, KeyCode::Backspace);
    assert_eq!(c.app.secret.as_ref().unwrap().len, SECRET.len() - 1);
    type_text(&mut c, "3");
    key(&mut c, KeyCode::Enter);
    assert!(c.app.secret.is_none());
    let said = notices(&c);
    assert!(
        said.contains("openai key set for this Connor process"),
        "{said}"
    );
    assert!(said.contains("never written to disk"), "{said}");

    type_line(&mut c, "/providers");
    let view = c.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, "Providers");
    let text = view.lines.join("\n");
    assert!(text.contains("openai      /login key"), "{text}");
    assert!(!text.contains(SECRET));
    c.app.overlay = None;

    // Nothing on screen, in the transcript, in the history or in any saved file.
    let everything = format!("{}{said}{}", screen(&c), all_files(&root));
    assert!(!everything.contains(SECRET), "the key leaked");

    type_line(&mut c, "/logout openai");
    let said = notices(&c);
    assert!(said.contains("/login key forgotten"), "{said}");
    type_line(&mut c, "/logout openai");
    assert!(
        notices(&c).contains("openai has no key to forget") || notices(&c).contains("environment")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn login_cancel_keeps_nothing_and_bad_providers_are_refused() {
    let root = repo(false);
    let mut c = controller(&root, false);
    type_line(&mut c, "/login openrouter");
    type_text(&mut c, SECRET);
    key(&mut c, KeyCode::Esc);
    assert!(c.app.secret.is_none());
    assert!(notices(&c).contains("no key was kept"));
    type_line(&mut c, "/providers");
    let text = c.app.overlay.as_ref().unwrap().lines.join("\n");
    assert!(!text.contains("openrouter  /login key"), "{text}");
    c.app.overlay = None;

    type_line(&mut c, "/login gemini");
    assert!(c.app.secret.is_none());
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap_or("")
            .contains("unknown provider")
    );

    // An empty key is refused without opening anything.
    key(&mut c, KeyCode::Esc);
    c.app.input.take();
    type_line(&mut c, "/login anthropic");
    key(&mut c, KeyCode::Enter);
    assert!(notices(&c).contains("key is empty"), "{}", notices(&c));
}

/// Waits until the new thread opened: its worktree is made on a worker.
async fn opened(c: &mut Controller) {
    for _ in 0..600 {
        c.drain();
        if c.app.status.thread_id.is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        c.app.status.thread_id.is_some(),
        "the new thread did not open"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_asks_first_refuses_dirty_worktrees_and_keeps_the_branch() {
    let root = repo(true);
    let mut c = controller(&root, true);
    type_line(&mut c, "/new to delete");
    opened(&mut c).await;
    let id = c.app.status.thread_id.clone().unwrap();
    let header = ThreadStore::new(&root).header(&id).unwrap();
    let worktree = header.worktree.unwrap();
    std::fs::write(root.join(&worktree.path).join("a/new.txt"), "x\n").unwrap();

    type_line(&mut c, "/delete");
    assert!(c.app.overlay.is_none(), "dirty: refused before asking");
    let flash = c.app.flash.clone().unwrap_or_default();
    assert!(flash.contains("--force"), "{flash}");

    c.app.input.take();
    type_line(&mut c, "/delete --force");
    let panel = c.app.choice.as_ref().unwrap();
    assert!(panel.title.contains("To delete"), "{}", panel.title);
    let body: Vec<&str> = panel.body.iter().map(|(_, l)| l.as_str()).collect();
    let text = body.join("\n");
    assert!(text.contains("uncommitted file(s) are lost"), "{text}");
    assert!(text.contains(&format!("Branch `{}` is kept", worktree.branch)));
    // Esc keeps the thread, and so does a second Enter: "Keep it" comes first.
    key(&mut c, KeyCode::Esc);
    assert!(c.app.choice.is_none());
    type_line(&mut c, "/delete --force");
    key(&mut c, KeyCode::Enter);
    assert!(c.app.choice.is_none());
    assert!(ThreadStore::new(&root).header(&id).is_ok());

    type_line(&mut c, "/delete --force");
    key(&mut c, KeyCode::Char('3'));
    assert!(ThreadStore::new(&root).header(&id).is_err(), "deleted");
    assert!(!root.join(&worktree.path).exists());
    assert_eq!(c.app.status.thread_id, None);
    let said = notices(&c);
    assert!(said.contains("is kept"), "{said}");
    assert!(c.app.threads.iter().all(|r| r.id != id));
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_hides_threads_until_shown() {
    let root = repo(false);
    let mut c = controller(&root, false);
    type_line(&mut c, "/new keep");
    type_line(&mut c, "/new hide me");
    let hidden = c.app.status.thread_id.clone().unwrap();
    type_line(&mut c, "/archive");
    assert!(ThreadStore::new(&root).header(&hidden).unwrap().archived);
    assert!(
        c.app.threads.iter().any(|r| r.id == hidden),
        "the open thread stays listed"
    );
    type_line(&mut c, "/new other");
    assert!(c.app.threads.iter().all(|r| r.id != hidden));
    type_line(&mut c, "/archive show");
    let row = c.app.threads.iter().find(|r| r.id == hidden).unwrap();
    assert!(row.label.ends_with("[archived]"), "{}", row.label);
    type_line(&mut c, "/archive hide");
    assert!(c.app.threads.iter().all(|r| r.id != hidden));

    c.open_thread(&hidden).unwrap();
    type_line(&mut c, "/archive off");
    assert!(!ThreadStore::new(&root).header(&hidden).unwrap().archived);
    type_line(&mut c, "/archive sideways");
    assert!(
        c.app
            .flash
            .as_deref()
            .unwrap_or("")
            .contains("/archive off")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_setup_opens_its_view() {
    let root = repo(false);
    let mut c = controller(&root, false);
    type_line(&mut c, "/terminal-setup");
    let view = c.app.overlay.as_ref().unwrap();
    assert_eq!(view.title, "Terminal setup");
    assert!(view.lines[0].starts_with("Terminal: "));
}
