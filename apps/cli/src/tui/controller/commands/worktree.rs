//! Worktree group (#268): diff, worktree. `/run` is in `run_actions.rs`.

use connor_backend::agent::{
    ApplyAsk, ApplyConfirm, ApplyMethod, ApplyPreview, ThreadHeader, ThreadWorktree,
    WorktreeHelpers,
};
use connor_backend::commands::ParsedCommand;

use super::Controller;
use crate::tui::diff::DiffHelpers;
use crate::tui::state::Overlay;

/// What `/worktree` and `/diff` say for a thread without a worktree.
const NO_WORKTREE: &str =
    "this thread works in place (no worktree): its changes are in the main tree (`git diff`)";

impl Controller {
    pub(super) fn worktree_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "diff" => self.show_diff(cmd.arg(0)),
            "worktree" => self.worktree_action(cmd.arg(0).unwrap_or_default()),
            "run" => self.run_action(cmd.arg(0).unwrap_or_default()),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// `/diff [path]` and key `d`: the diff overlay of the open thread's worktree, as of
    /// now (also during a run).
    pub(in crate::tui::controller) fn show_diff(
        &mut self,
        only: Option<&str>,
    ) -> Result<(), String> {
        let Some(worktree) = self.open_worktree()? else {
            self.app.transcript.notice(NO_WORKTREE.to_string());
            return Ok(());
        };
        if !WorktreeHelpers::exists(&self.root, &worktree) {
            return Err(format!(
                "the worktree folder {} was removed; the next message restores it from `{}`",
                worktree.path, worktree.branch
            ));
        }
        let diff = WorktreeHelpers::diff(&self.root, &worktree).map_err(|err| err.to_string())?;
        self.app.overlay = Some(DiffHelpers::overlay(&diff, only)?);
        Ok(())
    }

    /// ←/→ in the diff overlay.
    pub(in crate::tui::controller) fn move_file(&mut self, delta: isize) {
        if let Some(view) = &mut self.app.overlay {
            view.move_file(delta);
        }
    }

    fn worktree_action(&mut self, action: &str) -> Result<(), String> {
        let words: Vec<&str> = action.split_whitespace().collect();
        match words.as_slice() {
            [] => self.show_worktree(),
            ["merge-command"] => self.merge_command(),
            ["remove"] => self.remove_worktree(false),
            ["remove", "--force"] => self.remove_worktree(true),
            ["apply"] => self.preview_apply(None),
            ["apply", "confirm"] => self.confirm_apply(false),
            ["apply", "confirm", "--remove"] => self.confirm_apply(true),
            ["apply", method] if ApplyMethod::parse(method).is_some() => {
                self.preview_apply(ApplyMethod::parse(method))
            }
            _ => Err(format!(
                "unknown `/worktree {action}`; use `/worktree`, `/worktree merge-command`, `/worktree apply [ff|merge|cherry-pick]`, `/worktree apply confirm [--remove]` or `/worktree remove [--force]`"
            )),
        }
    }

    /// `/worktree`: path, branch, base, folder, uncommitted files, merge command.
    fn show_worktree(&mut self) -> Result<(), String> {
        let Some(worktree) = self.open_worktree()? else {
            self.app.transcript.notice(NO_WORKTREE.to_string());
            return Ok(());
        };
        let exists = WorktreeHelpers::exists(&self.root, &worktree);
        let uncommitted =
            WorktreeHelpers::uncommitted(&self.root, &worktree).map_err(|err| err.to_string())?;
        let ThreadWorktree { path, branch, base } = worktree;
        let folder = if exists {
            "exists".to_string()
        } else {
            "removed (the next message restores it from the branch)".to_string()
        };
        let lines = vec![
            format!("Path         {path}"),
            format!("Branch       {branch}"),
            format!("Base commit  {base}"),
            format!("Folder       {folder}"),
            format!("Uncommitted  {uncommitted} file(s)"),
            String::new(),
            format!("Merge        git merge {branch}"),
            "Connor never merges: run it in your main checkout, or open a pull request."
                .to_string(),
            String::new(),
            "/diff shows the changes; /worktree apply previews applying the branch to the main checkout; /worktree remove deletes the folder (the branch stays)."
                .to_string(),
        ];
        self.app.overlay = Some(Overlay::new("Worktree", lines));
        Ok(())
    }

    /// `/worktree merge-command`: prints `git merge connor/<id>`.
    fn merge_command(&mut self) -> Result<(), String> {
        let Some(worktree) = self.open_worktree()? else {
            self.app.transcript.notice(NO_WORKTREE.to_string());
            return Ok(());
        };
        self.app.transcript.notice(format!(
            "git merge {}   (run it in your main checkout; Connor never merges)",
            worktree.branch
        ));
        Ok(())
    }

    /// `/worktree remove [--force]`: deletes the folder and keeps the branch. Refuses during
    /// a run, for a delegated thread, and with uncommitted changes unless `force`.
    fn remove_worktree(&mut self, force: bool) -> Result<(), String> {
        self.not_running("remove the worktree")?;
        let header = self.required_header()?;
        Self::not_delegated(header)?;
        let Some(worktree) = header.worktree.clone() else {
            self.app.transcript.notice(NO_WORKTREE.to_string());
            return Ok(());
        };
        if !force {
            let count = WorktreeHelpers::uncommitted(&self.root, &worktree)
                .map_err(|err| err.to_string())?;
            if count > 0 {
                return Err(format!(
                    "{} has uncommitted changes ({count} file(s)); `/worktree remove --force` discards them",
                    worktree.path
                ));
            }
        }
        WorktreeHelpers::remove(&self.root, &worktree, force).map_err(|err| err.to_string())?;
        let branch = worktree.branch;
        self.app.transcript.notice(format!(
            "Worktree removed. Branch `{branch}` is kept: merge it with `git merge {branch}`, open a pull request, or delete it with `git branch -D {branch}`. The next message restores the folder from the branch."
        ));
        Ok(())
    }

    /// `/worktree apply [method]`: what applying the branch to the main checkout will do.
    /// Writes nothing; `/worktree apply confirm` applies this preview.
    fn preview_apply(&mut self, method: Option<ApplyMethod>) -> Result<(), String> {
        let header = self.required_header()?;
        Self::not_delegated(header)?;
        let Some(worktree) = header.worktree.clone() else {
            self.app.transcript.notice(NO_WORKTREE.to_string());
            return Ok(());
        };
        let id = header.id.clone();
        let preview = WorktreeHelpers::apply_preview(ApplyAsk {
            root: &self.root,
            worktree: &worktree,
            method,
            running: self.app.status.running,
        })
        .map_err(|err| err.to_string())?;
        self.app.overlay = Some(Overlay::new(
            "Apply to main checkout",
            Self::apply_lines(&preview),
        ));
        self.apply_preview = Some((id, preview));
        Ok(())
    }

    fn apply_lines(preview: &ApplyPreview) -> Vec<String> {
        let short = |c: &str| c.chars().take(10).collect::<String>();
        let into = preview
            .target_branch
            .as_deref()
            .unwrap_or("(detached HEAD)");
        let mut lines = vec![
            preview.summary.clone(),
            String::new(),
            format!("From   {} at {}", preview.branch, short(&preview.tip)),
            format!("Into   {into} at {}", short(&preview.target)),
            format!(
                "Methods possible: {}",
                if preview.methods.is_empty() {
                    "none".to_string()
                } else {
                    preview
                        .methods
                        .iter()
                        .map(|m| m.label())
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ),
            String::new(),
            format!("Commits ({})", preview.commits.len()),
        ];
        lines.extend(
            preview
                .commits
                .iter()
                .map(|c| format!("  {} {}", short(&c.id), c.summary)),
        );
        lines.push(format!("Files ({})", preview.files.len()));
        lines.extend(preview.files.iter().map(|f| format!("  {f}")));
        if !preview.conflicts_known {
            lines.push("Conflicts cannot be predicted for this method; a conflict aborts and leaves the main checkout as it was.".to_string());
        }
        if preview.uncommitted > 0 {
            lines.push(format!(
                "{} uncommitted file(s) in the worktree are not applied; commit them first.",
                preview.uncommitted
            ));
        }
        lines.push(String::new());
        if preview.blockers.is_empty() {
            lines.push("Confirm: /worktree apply confirm   (add --remove to remove the worktree folder after; the branch stays)".to_string());
        } else {
            lines.push("Refused now:".to_string());
            lines.extend(preview.blockers.iter().map(|b| format!("  - {b}")));
        }
        lines.push("Other method: /worktree apply ff | merge | cherry-pick. Connor never applies by itself.".to_string());
        lines
    }

    /// `/worktree apply confirm [--remove]`: applies the last preview of the open thread,
    /// only when the branch and the main checkout did not change since it.
    fn confirm_apply(&mut self, remove_worktree: bool) -> Result<(), String> {
        self.not_running("apply to the main checkout")?;
        let header = self.required_header()?;
        Self::not_delegated(header)?;
        let Some(worktree) = header.worktree.clone() else {
            self.app.transcript.notice(NO_WORKTREE.to_string());
            return Ok(());
        };
        let id = header.id.clone();
        let Some((_, preview)) = self.apply_preview.take().filter(|(seen, _)| *seen == id) else {
            return Err("preview it first with `/worktree apply`".to_string());
        };
        let outcome = WorktreeHelpers::apply(ApplyConfirm {
            root: &self.root,
            worktree: &worktree,
            method: preview.method,
            tip: &preview.tip,
            target: &preview.target,
            running: false,
            remove_worktree,
        })
        .map_err(|err| err.to_string())?;
        self.app.transcript.notice(outcome.notice);
        Ok(())
    }

    /// A delegated child works in its parent's checkout; removing it would delete the
    /// parent's worktree too.
    fn not_delegated(header: &ThreadHeader) -> Result<(), String> {
        if let connor_backend::agent::ThreadOrigin::Delegated { parent, .. } = &header.origin {
            return Err(format!(
                "this thread was delegated by `{parent}` and shares its worktree; remove it from the parent thread"
            ));
        }
        Ok(())
    }

    fn required_header(&self) -> Result<&ThreadHeader, String> {
        self.open
            .as_ref()
            .map(|o| &o.header)
            .ok_or_else(|| "open a thread first".to_string())
    }

    /// The open thread's worktree; `None` for a thread that works in place.
    fn open_worktree(&self) -> Result<Option<ThreadWorktree>, String> {
        Ok(self.required_header()?.worktree.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;

    use connor_backend::agent::{AgentThread, ThreadStore};
    use connor_backend::llm::{ModelSettings, Provider};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use crate::tui::TuiCommand;
    use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
    use crate::tui::keys::{Focus, KeyMap};
    use crate::tui::transcript::Entry;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A git repo with one commit: `a/f.txt`, `b/keep.txt`.
    fn git_repo() -> connor_backend::scope::TestRepo {
        let dir = connor_backend::scope::TestRepo::new("tui-worktree");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/f.txt"), "hello\n").unwrap();
        std::fs::write(dir.join("b/keep.txt"), "").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "commit.gpgsign", "false"],
            &["add", "-A"],
            &["commit", "-qm", "base"],
        ] {
            git(&dir, args);
        }
        dir.canonical()
    }

    fn controller(root: &Path, worktree: bool) -> Controller {
        Controller::new(ControllerInput {
            handle: tokio::runtime::Handle::current(),
            root: root.to_path_buf(),
            defaults: NewThreadDefaults {
                scope: ".".into(),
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

    fn press(c: &mut Controller, code: KeyCode) {
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        if let Some(action) = KeyMap::action(c.app.key_context(), key) {
            c.dispatch(action);
        }
    }

    /// Types `line` in the input, closes the popup and presses Enter.
    fn run(c: &mut Controller, line: &str) {
        c.app.input.take();
        c.app.focus = Focus::Input;
        for ch in line.chars() {
            press(c, KeyCode::Char(ch));
        }
        c.app.popup.closed = true;
        press(c, KeyCode::Enter);
    }

    fn last_notice(c: &Controller) -> String {
        c.app
            .transcript
            .entries
            .iter()
            .rev()
            .find_map(|e| match e {
                Entry::Notice(text) => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The open thread's worktree folder.
    fn worktree_dir(c: &Controller, root: &Path) -> PathBuf {
        let id = c.app.status.thread_id.clone().unwrap();
        root.join(format!(".connor-state/worktrees/{id}"))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn diff_view_lists_files_scrolls_and_filters() {
        let root = git_repo();
        let mut c = controller(&root, true);
        run(&mut c, "/new");
        let dir = worktree_dir(&c, &root);

        run(&mut c, "/diff");
        assert_eq!(c.app.overlay.take().unwrap().lines, ["No changes yet."]);

        std::fs::write(dir.join("a/f.txt"), "changed\nmore\n").unwrap();
        std::fs::write(dir.join("b/new.txt"), "new\n").unwrap();
        run(&mut c, "/diff");
        let view = c.app.overlay.as_ref().unwrap();
        let nav = view.diff.as_ref().unwrap();
        let files: Vec<(&str, usize, usize)> = nav
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.added, f.removed))
            .collect();
        assert_eq!(files, [("a/f.txt", 2, 1), ("b/new.txt", 1, 0)]);
        let second = nav.files[1].start;

        // → selects the next file and jumps; ↑ scrolls back and the selection follows;
        // Enter jumps to the selected file again.
        press(&mut c, KeyCode::Right);
        assert_eq!(c.app.overlay.as_ref().unwrap().scroll, second);
        press(&mut c, KeyCode::Up);
        let view = c.app.overlay.as_ref().unwrap();
        assert_eq!(
            (view.scroll, view.diff.as_ref().unwrap().selected),
            (second - 1, 0)
        );
        press(&mut c, KeyCode::PageDown);
        press(&mut c, KeyCode::Left);
        press(&mut c, KeyCode::Down);
        press(&mut c, KeyCode::Enter);
        assert_eq!(c.app.overlay.as_ref().unwrap().scroll, 0);
        press(&mut c, KeyCode::Char('q'));
        assert!(c.app.overlay.is_none());

        // `/diff <path>`: that file only; an unknown path is an error.
        run(&mut c, "/diff b/new.txt");
        let only = c.app.overlay.take().unwrap();
        assert_eq!(only.diff.unwrap().files.len(), 1);
        assert!(only.lines.iter().any(|l| l == "+new"));
        run(&mut c, "/diff zzz");
        assert!(
            c.app
                .flash
                .as_deref()
                .is_some_and(|f| f.contains("`zzz` has no changes")),
            "{:?}",
            c.app.flash
        );

        // `d` in a pane opens it too, also during a run.
        c.app.input.take();
        c.app.focus = Focus::Transcript;
        c.app.status.running = true;
        press(&mut c, KeyCode::Char('d'));
        assert_eq!(c.app.overlay.take().unwrap().diff.unwrap().files.len(), 2);
        c.app.status.running = false;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn threads_without_a_worktree_say_so() {
        let root = git_repo();
        let mut c = controller(&root, false);
        run(&mut c, "/diff");
        assert!(c.app.flash.is_some(), "needs a thread");
        run(&mut c, "/new");
        for line in ["/diff", "/worktree", "/worktree remove"] {
            run(&mut c, line);
            assert!(
                last_notice(&c).contains("works in place (no worktree)"),
                "{line}: {}",
                last_notice(&c)
            );
            assert!(c.app.overlay.is_none());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn worktree_shows_merge_command_and_removes_with_confirmation() {
        let root = git_repo();
        let mut c = controller(&root, true);
        run(&mut c, "/new");
        let id = c.app.status.thread_id.clone().unwrap();
        let dir = worktree_dir(&c, &root);
        std::fs::write(dir.join("b/new.txt"), "new\n").unwrap();

        run(&mut c, "/worktree");
        let text = c.app.overlay.take().unwrap().lines.join("\n");
        for want in [
            format!(".connor-state/worktrees/{id}"),
            format!("connor/{id}"),
            "Folder       exists".to_string(),
            "Uncommitted  1 file(s)".to_string(),
            format!("git merge connor/{id}"),
        ] {
            assert!(text.contains(&want), "missing `{want}` in:\n{text}");
        }
        run(&mut c, "/worktree merge-command");
        assert!(last_notice(&c).starts_with(&format!("git merge connor/{id}")));
        run(&mut c, "/worktree merge");
        assert!(
            c.app
                .flash
                .as_deref()
                .unwrap()
                .contains("unknown `/worktree merge`")
        );

        // Uncommitted changes: refused, the input stays for `--force`.
        run(&mut c, "/worktree remove");
        let flash = c.app.flash.clone().unwrap();
        assert!(flash.contains("uncommitted changes (1 file(s))"), "{flash}");
        assert_eq!(c.app.input.text(), "/worktree remove");
        assert!(dir.is_dir());

        // Refused during a run.
        c.app.status.running = true;
        run(&mut c, "/worktree remove --force");
        assert!(c.app.flash.as_deref().unwrap().contains("during a run"));
        c.app.status.running = false;

        // Refused for a delegated child: it shares the parent's worktree.
        let store = ThreadStore::new(&root);
        let (header, _, _) = store.load(&id).unwrap();
        let mut child = header.clone();
        child.id = "child1".into();
        child.origin = connor_backend::agent::ThreadOrigin::Delegated {
            parent: id.clone(),
            call: "call1".into(),
        };
        store
            .create(
                &child,
                &AgentThread::new("child1".into(), ".".into(), "sub".into()),
            )
            .unwrap();
        c.open_thread("child1").unwrap();
        run(&mut c, "/worktree remove --force");
        let flash = c.app.flash.clone().unwrap();
        assert!(flash.contains(&format!("delegated by `{id}`")), "{flash}");
        assert!(dir.is_dir());

        // `--force` removes the folder and keeps the branch.
        c.open_thread(&id).unwrap();
        run(&mut c, "/worktree remove --force");
        assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
        assert!(!dir.exists());
        assert!(last_notice(&c).contains("Worktree removed"));
        assert!(git(&root, &["branch", "--list", &format!("connor/{id}")]).contains(&id));
        run(&mut c, "/worktree");
        let text = c.app.overlay.take().unwrap().lines.join("\n");
        assert!(text.contains("Folder       removed"), "{text}");
        run(&mut c, "/diff");
        assert!(c.app.flash.as_deref().unwrap().contains("was removed"));
    }

    fn commit(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", &format!("edit {file}")]);
    }

    fn head(root: &Path) -> String {
        git(root, &["rev-parse", "HEAD"]).trim().to_string()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn worktree_apply_previews_refuses_and_applies_only_on_confirm() {
        let root = git_repo();
        let mut c = controller(&root, true);
        run(&mut c, "/new");
        let dir = worktree_dir(&c, &root);
        commit(&dir, "b/new.txt", "new\n");
        let before = head(&root);

        // Confirm without a preview is refused.
        run(&mut c, "/worktree apply confirm");
        assert!(c.app.flash.as_deref().unwrap().contains("preview it first"));

        run(&mut c, "/worktree apply");
        let text = c.app.overlay.take().unwrap().lines.join("\n");
        assert!(
            text.starts_with("Fast-forward `main`: 1 commit(s), 1 file(s)."),
            "{text}"
        );
        assert!(
            text.contains("edit b/new.txt") && text.contains("  b/new.txt"),
            "{text}"
        );
        assert!(text.contains("Confirm: /worktree apply confirm"), "{text}");
        assert_eq!(head(&root), before, "the preview writes nothing");

        // Refused during a run, and with a dirty main checkout.
        c.app.status.running = true;
        run(&mut c, "/worktree apply confirm");
        assert!(c.app.flash.as_deref().unwrap().contains("during a run"));
        c.app.status.running = false;
        std::fs::write(root.join("a/f.txt"), "dirty\n").unwrap();
        run(&mut c, "/worktree apply");
        let text = c.app.overlay.take().unwrap().lines.join("\n");
        assert!(
            text.contains("Refused now:") && text.contains("uncommitted changes"),
            "{text}"
        );
        run(&mut c, "/worktree apply confirm");
        assert!(
            c.app
                .flash
                .as_deref()
                .unwrap()
                .contains("uncommitted changes")
        );
        assert_eq!(head(&root), before);
        git(&root, &["checkout", "--", "a/f.txt"]);

        // A conflict aborts; the main checkout keeps its HEAD and files.
        commit(&dir, "a/f.txt", "thread\n");
        commit(&root, "a/f.txt", "main\n");
        let main = head(&root);
        run(&mut c, "/worktree apply cherry-pick");
        c.app.overlay.take();
        run(&mut c, "/worktree apply confirm");
        let flash = c.app.flash.clone().unwrap();
        assert!(
            flash.contains("conflicts in `a/f.txt`") && flash.contains("unchanged"),
            "{flash}"
        );
        assert_eq!(head(&root), main);
        assert_eq!(
            std::fs::read_to_string(root.join("a/f.txt")).unwrap(),
            "main\n"
        );

        // Resolve on the thread branch, then merge and remove the worktree.
        git(&dir, &["merge", "-q", "-X", "ours", "main"]);
        run(&mut c, "/worktree apply merge");
        c.app.overlay.take();
        run(&mut c, "/worktree apply confirm --remove");
        assert!(c.app.flash.is_none(), "{:?}", c.app.flash);
        assert!(last_notice(&c).contains("by merge"), "{}", last_notice(&c));
        assert!(!dir.exists());
        assert_eq!(
            std::fs::read_to_string(root.join("a/f.txt")).unwrap(),
            "thread\n"
        );
        assert!(root.join("b/new.txt").is_file());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_actions_start_show_output_and_stop() {
        let root = git_repo();
        std::fs::write(
            root.join(".connor.jsonc"),
            r#"{ "title": "Root", "scripts": { "run": { "hi": "echo \"hi $CONNOR_PORT\"; exec sleep 30" } } }"#,
        )
        .unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "run"]);
        let mut c = controller(&root, true);
        run(&mut c, "/new");
        run(&mut c, "/run");
        let text = c.app.overlay.take().unwrap().lines.join("\n");
        assert!(text.contains("hi  idle"), "{text}");
        run(&mut c, "/run hi");
        assert!(
            last_notice(&c).contains("started `hi`"),
            "{:?}",
            c.app.flash
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let output = loop {
            run(&mut c, "/run hi output");
            let text = c.app.overlay.take().unwrap().lines.join("\n");
            if text.contains("hi 20000") || std::time::Instant::now() > deadline {
                break text;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert!(
            output.contains("running") && output.contains("hi 20000"),
            "{output}"
        );
        run(&mut c, "/run hi stop");
        assert!(
            last_notice(&c).contains("stopping `hi`"),
            "{:?}",
            c.app.flash
        );
        run(&mut c, "/run nope");
        assert!(c.app.flash.as_deref().unwrap().contains("actions: hi"));
        run(&mut c, "/run hi bogus");
        assert!(c.app.flash.as_deref().unwrap().contains("unknown `/run"));
    }
}
