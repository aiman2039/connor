//! What the three views show and what their keys do: the open thread's status and changes,
//! the thread list, the start screen, and the command line that takes the place of a draft.

use std::collections::HashMap;
use std::sync::mpsc::TryRecvError;

use connor_backend::agent::{
    AgentRunner, CliStates, PermissionStore, PermissionsView, ThreadHeader, ThreadRunStatus,
    ThreadSummary, ThreadWorktree, TurnGateHelpers, WorktreeHelpers,
};
use connor_backend::llm::ApiAccount;

use super::Controller;
use super::context_kept::Holds;
use crate::tui::diff::{ChangedFile, Changes, DiffHelpers, DiffKind, DiffLine};
use crate::tui::keys::View;
use crate::tui::menu::MenuHelpers;
use crate::tui::panel::{Panel, PanelAct, PanelOption};
use crate::tui::sheet::SheetKind;
use crate::tui::state::{Popup, Status};
use crate::tui::transcript::{Entry, Transcript};
use crate::tui::tree::{TreeHelpers, TreeInput};

/// Threads whose changed files are counted when the list opens.
const COUNTED: usize = 12;

impl Controller {
    // ----- moving between views -----

    /// Tab. Without a thread there are no changes to look at.
    pub(super) fn next_view(&mut self) {
        let next = match self.app.view.next() {
            View::Changes if self.open.is_none() => View::Threads,
            next => next,
        };
        self.show_view(next);
    }

    pub(super) fn show_view(&mut self, view: View) {
        // A command line belongs to the view it was started in: its draft comes back.
        if let Some((_, draft)) = self.take_held() {
            self.app.input.restore(draft);
        }
        match view {
            View::Chat => {}
            View::Changes => self.refresh_changes(),
            View::Threads => {
                self.app.thread_query.clear();
                self.app.thread_cursor = 0;
                self.refresh_threads();
                self.app.thread_cursor = self.app.first_thread();
                self.count_changes();
            }
        }
        self.app.view = view;
    }

    /// Esc in Changes or Threads.
    pub(super) fn back(&mut self) {
        if self.app.view == View::Threads && !self.app.thread_query.is_empty() {
            self.app.thread_query.clear();
            self.app.thread_cursor = self.app.first_thread();
        } else {
            self.app.view = View::Chat;
        }
    }

    /// The first line of a notice added after `before` entries.
    pub(super) fn new_notice(&self, before: usize) -> Option<String> {
        let entries = &self.app.transcript.entries;
        entries.get(before..)?.iter().rev().find_map(|e| match e {
            Entry::Notice(text) => text.lines().next().map(str::to_string),
            _ => None,
        })
    }

    // ----- a command line over a draft -----

    /// `/` in Changes: the menu, over the draft.
    pub(super) fn open_menu(&mut self) {
        self.draft_line("/");
    }

    /// Puts a command line in the message; what was there comes back after it.
    pub(super) fn draft_line(&mut self, line: &str) {
        let view = self.app.view;
        let draft = self.app.input.take();
        if self.held.is_none() {
            self.held = Some((view, draft));
            self.app.over = Some(view);
        }
        self.app.view = View::Chat;
        self.app.overlay = None;
        self.app.sheet = None;
        self.app.input.restore(line.to_string());
        self.reopen_popup();
        self.reload_custom();
    }

    /// The draft a command line took the place of, and its view.
    pub(super) fn take_held(&mut self) -> Option<(View, String)> {
        self.app.over = None;
        self.held.take()
    }

    /// The command line was erased or closed: the draft and the view it covered.
    pub(super) fn drop_line(&mut self) {
        if let Some((view, draft)) = self.take_held() {
            self.app.input.restore(draft);
            self.app.view = view;
            self.app.popup.closed = true;
        }
    }

    /// Esc in the menu.
    pub(super) fn close_popup(&mut self) {
        if self.held.is_some() {
            self.app.input.take();
            self.drop_line();
        } else if !MenuHelpers::known(
            self.app.input.text().trim_start_matches('/'),
            &self.app.custom,
        ) {
            self.app.input.take();
            self.app.popup = Popup::default();
        } else {
            self.app.popup.closed = true;
        }
    }

    // ----- the thread list -----

    /// A typed character (`Some`) or Backspace (`None`) in the thread list.
    pub(super) fn filter_threads(&mut self, c: Option<char>) {
        match c {
            Some(c) => self.app.thread_query.push(c),
            None => {
                self.app.thread_query.pop();
            }
        }
        self.app.thread_cursor = self.app.first_thread();
    }

    /// Opens the thread; the open one just comes back on screen.
    pub(super) fn go_to_thread(&mut self, id: &str) -> Result<(), String> {
        if self.open.as_ref().is_some_and(|o| o.header.id == id) {
            self.app.view = View::Chat;
            return Ok(());
        }
        if self.threads.is_running(id) {
            return Err(
                "This thread works in the background for its lead. Press / on it to message or stop it; open it when it stops"
                    .to_string(),
            );
        }
        self.open_thread(id)
    }

    /// "+ New thread": the start screen. The thread is made with its first message.
    pub(super) fn leave_thread(&mut self) -> Result<(), String> {
        self.not_running("start a new thread")?;
        self.close_thread();
        self.app.view = View::Chat;
        Ok(())
    }

    /// No thread is open any more.
    pub(super) fn close_thread(&mut self) {
        self.end_session();
        self.open = None;
        let steps = self.app.transcript.steps;
        self.app.transcript = Transcript {
            steps,
            ..Transcript::default()
        };
        self.app.request = None;
        self.app.todos.clear();
        self.app.changes = Changes::default();
        self.app.recent_cursor = None;
        // Plan mode belongs to the thread that was open.
        self.app.status.plan = false;
        self.app.status = self.status();
        self.reload_queue();
        self.refresh_threads();
    }

    pub(super) fn refresh_workspace(&mut self) {
        let dir = self.open.as_ref().map_or(&self.root, |o| &o.thread_root);
        self.app.status.directory = dir.display().to_string();
        self.app.status.branch = crate::tui::system::git_branch(dir);
    }

    pub(super) fn refresh_threads(&mut self) {
        self.refresh_workspace();
        self.listed_at = std::time::Instant::now();
        let mut threads = self.store.summaries().unwrap_or_default();
        let current = self.open.as_ref().map(|o| o.header.id.clone());
        self.notify_background(&threads, current.as_deref());
        self.mark_running(&mut threads);
        // The caps count archived threads too.
        let every = threads.clone();
        // Archived threads are hidden unless `/archive show`; the open one stays listed.
        threads.retain(|t| {
            self.show_archived || !t.header.archived || Some(&t.header.id) == current.as_ref()
        });
        let waits = self.wait_texts(&threads);
        let budgets = threads
            .iter()
            .filter(|t| t.header.orchestrate)
            .map(|lead| {
                let id = &lead.header.id;
                let budget = AgentRunner::lead_budget(&self.root, &every, id);
                (id.clone(), budget)
            })
            .collect();
        self.app.doing = self.threads.doing();
        self.count_workers(&threads);
        let mut rows = TreeHelpers::rows(&TreeInput {
            threads: &threads,
            now_ms: Self::now_ms(),
            waits: &waits,
            budgets: &budgets,
        });
        self.add_waiting(&mut rows, &every);
        let selected = self.app.selected_thread();
        self.app.set_threads(rows, selected.as_deref());
        self.app.status.title = self.title();
    }

    /// What each blocked thread waits for, in one line. A thread that is not open is read
    /// once per save.
    fn wait_texts(&mut self, threads: &[ThreadSummary]) -> HashMap<String, String> {
        let mut texts = HashMap::new();
        let mut read = HashMap::new();
        for thread in threads {
            if thread.status != ThreadRunStatus::Blocked {
                continue;
            }
            let id = &thread.header.id;
            let scope = thread.scope.as_deref().unwrap_or(".");
            let here = self.open.as_ref().is_some_and(|o| o.header.id == *id);
            let live = self.threads.approval(id).or_else(|| {
                let request = self.app.request.as_ref().filter(|_| here)?;
                request.approval.clone()
            });
            let text = if let Some(approval) = live {
                Panel::one_line(&approval, scope)
            } else {
                let known = self.waits.get(id).filter(|(at, _)| *at == thread.last_ms);
                let text = known.map(|(_, text)| text.clone()).or_else(|| {
                    let (_, thread, _) = self.store.load(id).ok()?;
                    Some(Panel::one_line(thread.pending?.approval(), scope))
                });
                let Some(text) = text else { continue };
                read.insert(id.clone(), (thread.last_ms, text.clone()));
                text
            };
            texts.insert(id.clone(), text);
        }
        self.waits = read;
        texts
    }

    /// How many files the listed threads changed, read at the same time.
    fn count_changes(&mut self) {
        let mut worktrees: Vec<(String, ThreadWorktree)> = Vec::new();
        for row in &self.app.threads {
            if worktrees.len() == COUNTED {
                break;
            }
            let worktree = self.store.header(&row.id).ok().and_then(|h| h.worktree);
            if let Some(worktree) = worktree.filter(|w| WorktreeHelpers::exists(&self.root, w)) {
                worktrees.push((row.id.clone(), worktree));
            }
        }
        let root = &self.root;
        self.app.changed = std::thread::scope(|scope| {
            let jobs: Vec<_> = worktrees
                .iter()
                .map(|(id, worktree)| {
                    let count = move || {
                        let diff = WorktreeHelpers::diff(root, worktree).ok()?;
                        Some((id.clone(), diff.files.len()))
                    };
                    scope.spawn(count)
                })
                .collect();
            jobs.into_iter()
                .filter_map(|job| job.join().ok().flatten())
                .collect()
        });
    }

    /// While the list shows: counts the changed files of the workers that run or saved
    /// since the last count, off this thread. [`Self::poll_workers`] takes the result.
    fn count_workers(&mut self, threads: &[ThreadSummary]) {
        if self.app.view != View::Threads || self.counting.is_some() {
            return;
        }
        let mut worktrees = Vec::new();
        for thread in threads {
            let ThreadHeader { id, worktree, .. } = &thread.header;
            let known = self.counted.get(id) == Some(&thread.last_ms);
            if worktrees.len() == COUNTED
                || !thread.header.origin.is_spawned()
                || (known && thread.status != ThreadRunStatus::Working)
            {
                continue;
            }
            if let Some(worktree) = worktree {
                self.counted.insert(id.clone(), thread.last_ms);
                worktrees.push((id.clone(), worktree.clone()));
            }
        }
        if worktrees.is_empty() {
            return;
        }
        let root = self.root.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.bridge.handle().spawn_blocking(move || {
            let counts: HashMap<String, usize> = worktrees
                .into_iter()
                .filter_map(|(id, worktree)| {
                    let diff = WorktreeHelpers::diff(&root, &worktree).ok()?;
                    Some((id, diff.files.len()))
                })
                .collect();
            let _ = tx.send(counts);
        });
        self.counting = Some(rx);
    }

    /// Each tick: what the workers do now, and a finished count.
    pub(super) fn poll_workers(&mut self) {
        if let Some(counting) = &self.counting {
            match counting.try_recv() {
                Ok(counts) => {
                    self.app.changed.extend(counts);
                    self.counting = None;
                }
                Err(TryRecvError::Disconnected) => self.counting = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.app.shown() == View::Threads {
            self.app.doing = self.threads.doing();
        }
    }

    // ----- the open thread's status and changes -----

    /// The thread's name: its title, its goal, or the first message.
    pub(super) fn title(&self) -> String {
        let Some(open) = &self.open else {
            return String::new();
        };
        let first = self.app.transcript.entries.iter().find_map(|e| match e {
            Entry::User(text) => Some(text.as_str()),
            _ => None,
        });
        TreeHelpers::name(open.header.label().or(first).unwrap_or("New thread"))
    }

    pub(super) fn status(&self) -> Status {
        let status = self.thread_status();
        Status {
            runs_on: self.runs_on(status.effort.as_deref()),
            ..status
        }
    }

    fn thread_status(&self) -> Status {
        let gate_root = self.open.as_ref().map_or(&self.root, |o| &o.thread_root);
        let gate_off = TurnGateHelpers::state(gate_root)
            .off_reason()
            .map(str::to_string);
        let permission =
            PermissionStore::user().map_or_default(|store| PermissionsView::of(&store).mode);
        let common = Status {
            directory: gate_root.display().to_string(),
            branch: self.app.status.branch.clone(),
            gate_off,
            permission,
            compact_at: self.effective_compact_at(),
            title: self.title(),
            ..Status::default()
        };
        let Some(open) = &self.open else {
            let settings = &self.defaults.settings;
            return Status {
                model: settings.model.clone(),
                effort: settings
                    .provider
                    .supports_effort()
                    .then(|| settings.effort.clone()),
                scope: self.defaults.scope.clone(),
                plan: self.app.status.plan,
                ..common
            };
        };
        let header = &open.header;
        let supports_effort =
            ApiAccount::parse(&header.provider).is_some_and(|a| a.provider.supports_effort());
        Status {
            model: header.model.clone(),
            effort: supports_effort.then(|| {
                let default = self.models.default_effort();
                header.effort.clone().unwrap_or_else(|| default.to_string())
            }),
            priced: Some((header.provider.clone(), header.model.clone())),
            cli: CliStates::instance_of(&header.provider)
                .and_then(|_| CliStates::new(&self.root).load(&header.id)),
            scope: self.scope(),
            thread_id: Some(header.id.clone()),
            running: self.app.status.running,
            cancelling: self.app.status.cancelling,
            stalled_secs: self.app.status.stalled_secs,
            activity: self.app.status.activity.clone(),
            plan: open.run.thread().map_or(self.app.status.plan, |t| t.plan),
            ..common
        }
    }

    /// Reads the open thread's worktree again, keeping the file and line on screen.
    pub(super) fn refresh_changes(&mut self) {
        let next = self.read_changes();
        self.app.changes = self.app.changes.renewed(next);
    }

    fn read_changes(&self) -> Changes {
        let note = |text: String| Changes {
            note: Some(text),
            ..Changes::default()
        };
        let Some(open) = &self.open else {
            return note("No thread is open.".to_string());
        };
        let Some(worktree) = &open.header.worktree else {
            return note(
                "This thread edits your main checkout directly. `git diff` shows what changed."
                    .to_string(),
            );
        };
        if !WorktreeHelpers::exists(&self.root, worktree) {
            return note(Self::removed_worktree(worktree));
        }
        let diff = match WorktreeHelpers::diff(&self.root, worktree) {
            Ok(diff) => diff,
            Err(err) => return note(err.to_string()),
        };
        let mut files = DiffHelpers::files(&diff.diff);
        // A diff over the size limit names the files it left out.
        for path in &diff.files {
            if !files.iter().any(|f| f.path == *path) {
                files.push(ChangedFile {
                    path: path.clone(),
                    lines: vec![DiffLine {
                        kind: DiffKind::Note,
                        number: None,
                        text: "Not shown: the changes are too large.".to_string(),
                    }],
                    ..ChangedFile::default()
                });
            }
        }
        Changes {
            files,
            branch: diff.branch,
            truncated: diff.truncated,
            ..Changes::default()
        }
    }

    pub(super) fn removed_worktree(worktree: &ThreadWorktree) -> String {
        format!(
            "the worktree folder {} was removed; the next message restores it from `{}`",
            worktree.path, worktree.branch
        )
    }

    /// Enter in Changes: what comes next.
    pub(super) fn file_menu(&mut self) -> Result<(), String> {
        let file = self.app.changes.file().ok_or("there are no changes yet")?;
        let name = file.path.rsplit('/').next().unwrap_or(&file.path);
        let options = vec![
            PanelOption::new("Review all changes", PanelAct::Run("review".to_string())),
            PanelOption::new(
                "Apply all changes to your main checkout",
                PanelAct::Run("worktree apply".to_string()),
            )
            .detail("shows what will happen first"),
            PanelOption::new(
                format!("Undo the changes to {name}"),
                PanelAct::AskUndo(file.path.clone()),
            ),
        ];
        self.app.choice = Some(Panel::menu(file.path.clone(), Vec::new(), options));
        Ok(())
    }

    pub(super) fn ask_undo(&mut self, path: String) {
        self.app.choice = Some(Panel::confirm(
            format!("Undo the changes to {path}?"),
            vec!["The file goes back to how it was when this thread started.".to_string()],
            vec![
                PanelOption::new("Keep them", PanelAct::Close),
                PanelOption::new("Undo them", PanelAct::UndoFile(path)),
            ],
        ));
    }

    /// Puts the file back and tells the model, so it does not trust what it wrote.
    pub(super) fn undo_file(&mut self, path: &str) -> Result<(), String> {
        self.not_running("undo changes")?;
        if self.app.request.is_some() {
            return Err("answer the waiting request first".to_string());
        }
        let open = self.open.as_ref().ok_or("open a thread first")?;
        let worktree = open.header.worktree.as_ref();
        let worktree = worktree.ok_or("this thread has no worktree")?;
        WorktreeHelpers::undo_file(&self.root, worktree, path).map_err(|err| err.to_string())?;
        self.change_thread("undo changes", |thread| {
            thread.add_context(&format!(
                "The user undid your changes to `{path}`: it is as it was when this thread started. Read it again before you edit it."
            ));
        })?;
        self.refresh_changes();
        self.app.flash = Some(format!("Undid the changes to {path}"));
        Ok(())
    }
}

/// Keys in a list over the view (models, permissions, context).
impl Controller {
    pub(super) fn sheet_side(&mut self, delta: isize) -> Result<(), String> {
        let Some(sheet) = &mut self.app.sheet else {
            return Ok(());
        };
        if sheet.kind == SheetKind::Context {
            return self.context_side(delta);
        }
        sheet.side(delta);
        if matches!(sheet.kind, SheetKind::ContextText | SheetKind::ContextPin) {
            sheet.subtitle = Holds::chosen(sheet).says().to_string();
        }
        Ok(())
    }

    /// A typed character (`Some`) or Backspace (`None`) in the filter.
    pub(super) fn sheet_type(&mut self, c: Option<char>) {
        let Some(sheet) = &mut self.app.sheet else {
            return;
        };
        if let Some(query) = &mut sheet.query {
            match c {
                Some(c) => query.push(c),
                None => {
                    query.pop();
                }
            }
            sheet.selected = 0;
        }
        if sheet.kind == SheetKind::ContextPin {
            let query = sheet.query.clone().unwrap_or_default();
            let rows = self.pin_rows(&query);
            if let Some(sheet) = &mut self.app.sheet {
                sheet.rows = rows;
            }
        }
    }

    /// Enter in a list.
    pub(super) fn sheet_pick(&mut self) -> Result<(), String> {
        let Some(sheet) = &self.app.sheet else {
            return Ok(());
        };
        if sheet.kind == SheetKind::ContextText {
            return self.save_note();
        }
        if sheet.kind == SheetKind::Ask {
            return self.run_ask();
        }
        let Some(item) = sheet.picked() else {
            return Ok(());
        };
        let choice = sheet.choice.as_ref();
        let extra = choice.and_then(|c| c.options.get(c.selected).cloned());
        match sheet.kind {
            SheetKind::Providers | SheetKind::Models => self.pick_model(&item.id, extra.as_deref()),
            SheetKind::Permissions => self.set_permission_mode(&item.id),
            SheetKind::Context | SheetKind::ContextOwn => self.context_pick(),
            SheetKind::ContextPin => self.pick_pin(&item.id),
            SheetKind::ContextHistory => self.pick_history(&item.id),
            SheetKind::ContextText | SheetKind::Ask => Ok(()),
        }
    }
}
