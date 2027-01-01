//! `/worktree list` and `/worktree clean` without an open thread. No model, no terminal.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use connor_backend::llm::{ModelSettings, Provider};
use connor_backend::scope::TestRepo;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::tui::TuiCommand;
use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use crate::tui::keys::KeyMap;
use crate::tui::transcript::Entry;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repo with the worktree `linked`, which has a build folder and a file of the user.
fn repo() -> (TestRepo, PathBuf) {
    let dir = TestRepo::new("tui-cleanup").canonical();
    std::fs::write(dir.join(".gitignore"), "target/\nlinked/\n.connor-state/\n").unwrap();
    std::fs::write(dir.join(".connor.jsonc"), "{}").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "base"],
        &["worktree", "add", "-q", "linked", "-b", "side"],
    ] {
        git(&dir, args);
    }
    let linked = dir.join("linked");
    std::fs::create_dir_all(linked.join("target")).unwrap();
    std::fs::write(linked.join("target/CACHEDIR.TAG"), "x").unwrap();
    std::fs::write(linked.join("mine.txt"), "keep").unwrap();
    (dir, linked)
}

fn controller(root: &Path) -> Controller {
    Controller::new(ControllerInput {
        handle: tokio::runtime::Handle::current(),
        root: root.to_path_buf(),
        defaults: NewThreadDefaults {
            scope: ".".into(),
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

fn type_line(c: &mut Controller, line: &str) {
    let keys = line.chars().map(KeyCode::Char).chain([KeyCode::Enter]);
    for code in keys {
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        if let Some(action) = KeyMap::action(c.app.key_context(), key) {
            c.dispatch(action);
        }
    }
}

async fn finished(c: &mut Controller) {
    for _ in 0..1500 {
        c.drain();
        if c.cleanup.running.is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(c.cleanup.running.is_none(), "the job did not end");
}

fn shown(c: &Controller) -> String {
    c.app.overlay.as_ref().unwrap().lines.join("\n")
}

fn notices(c: &Controller) -> String {
    let all: Vec<&str> = c
        .app
        .transcript
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Notice(n) => Some(n.as_str()),
            _ => None,
        })
        .collect();
    all.join("\n")
}

#[tokio::test(flavor = "multi_thread")]
async fn worktrees_are_listed_without_a_thread_and_a_closed_window_stays_closed() {
    let (root, _) = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/worktree");
    finished(&mut c).await;
    assert!(shown(&c).contains("linked"), "{}", shown(&c));
    assert!(c.open.is_none());

    c.app.overlay = None;
    type_line(&mut c, "/worktree list");
    c.app.overlay = None;
    finished(&mut c).await;
    assert!(c.app.overlay.is_none());

    type_line(&mut c, "/worktree clean --every");
    let flash = c.app.flash.clone().unwrap();
    assert!(flash.contains("unknown option `--every`"), "{flash}");
}

#[tokio::test(flavor = "multi_thread")]
async fn clean_removes_only_what_the_user_confirmed() {
    let (root, linked) = repo();
    let mut c = controller(&root);
    type_line(&mut c, "/worktree clean confirm");
    assert!(c.app.flash.as_deref().unwrap().contains("preview it first"));
    c.app.input.take();

    // Nothing is merged here: there is nothing to offer.
    type_line(&mut c, "/worktree clean --all");
    finished(&mut c).await;
    assert!(c.app.choice.is_none(), "{}", shown(&c));
    c.app.overlay = None;

    type_line(&mut c, "/worktree clean --all --builds");
    finished(&mut c).await;
    assert!(shown(&c).contains("linked"), "{}", shown(&c));
    assert!(linked.join("target").exists(), "only a preview");
    c.choose("Delete them").unwrap();
    finished(&mut c).await;
    assert!(notices(&c).contains("removed  "), "{}", notices(&c));
    assert!(!linked.join("target").exists());
    assert!(linked.join("mine.txt").exists());
}
