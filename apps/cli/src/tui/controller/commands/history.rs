//! History group (#267): compact, handoff. `/context` runs in `context.rs`,
//! `/copy` and `/export` in `share.rs`.

use connor_backend::agent::{
    AgentThread, NewQueued, QueuedFrom, ThreadHeader, ThreadQueue, ThreadStore,
};
use connor_backend::commands::ParsedCommand;

use super::Controller;
use crate::tui::bridge::Job;
use crate::tui::controller::AfterRun;
use crate::tui::controller::ShowThread;
use crate::tui::queue::RunOutcome;
use crate::tui::state::Overlay;
use crate::tui::system::external::{EditRequest, EditTarget};

impl Controller {
    pub(super) fn history_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "trace" => {
                let mut overlay = Overlay::new("Session inspector", Vec::new());
                overlay.trace = Some(crate::tui::trace::Inspector::new(
                    &self.root,
                    self.open.as_ref().map(|o| o.header.id.as_str()),
                )?);
                self.app.overlay = Some(overlay);
                Ok(())
            }
            "compact" => self.compact_now(cmd.arg(0)),
            "handoff" => self.handoff_command(),
            "context" => self.context_command(cmd.arg(0)),
            "copy" => self.copy_reply(cmd.arg(0)),
            "export" => self.export_thread(&cmd.args),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// The edit the main loop should open now, if any.
    pub fn take_edit(&mut self) -> Option<EditRequest> {
        self.edit.take()
    }

    /// Saves the text from the editor (or reports why the editor failed).
    /// `Some(reason)` when nothing was saved, so the editor can show it too.
    pub fn finish_edit(
        &mut self,
        request: &EditRequest,
        text: Result<String, String>,
    ) -> Option<String> {
        let result = text.and_then(|text| match &request.target {
            EditTarget::Plan => self.save_plan(&text),
            EditTarget::Fleet => self.save_fleet(&text),
            EditTarget::Summary => self.save_summary(&text),
            EditTarget::Context => self.save_notes(&text),
            EditTarget::Lasting { at, kept } => self.save_lasting((*at, *kept), &text),
            EditTarget::History { place, .. } => self.save_history(*place, &text),
            EditTarget::File { path } => self.save_context_file(path, &text),
            EditTarget::Spec { folder } => self.save_spec(folder, &text),
            EditTarget::Meta { folder } => self.save_meta(folder, &text),
            EditTarget::Kept(kept) => self.save_kept_file(*kept, &text),
        });
        match result {
            Ok(()) => None,
            Err(reason) => {
                self.app.transcript.notice(reason.clone());
                Some(reason)
            }
        }
    }

    /// Called by `finish` when a run ends; runs what `/compact` or `/handoff` left.
    pub(in crate::tui::controller) fn after_history_job(&mut self, outcome: RunOutcome) {
        let next = self.after_run.take();
        let Some(next) = next.filter(|_| outcome == RunOutcome::Ended) else {
            return;
        };
        let result = match next {
            AfterRun::ShowSummary => self.show_summary(),
            AfterRun::Handoff => self.handoff(),
        };
        if let Err(reason) = result {
            self.app.transcript.notice(reason);
        }
    }

    /// `/compact [focus]`: a background run that only compacts; shows the summary after.
    fn compact_now(&mut self, focus: Option<&str>) -> Result<(), String> {
        self.idle_thread()?;
        self.app.transcript.notice(match focus {
            Some(focus) => format!("compacting older turns (focus: {focus})…"),
            None => "compacting older turns…".to_string(),
        });
        self.start_then(
            Job::Compact(focus.map(str::to_string)),
            AfterRun::ShowSummary,
        )
    }

    /// `/context summary` and `/context summary edit`.
    pub(super) fn summary_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        match arg.map(str::trim) {
            None | Some("") => self.show_summary(),
            Some("edit") => {
                let thread = self.idle_thread()?;
                self.edit = Some(EditRequest {
                    target: EditTarget::Summary,
                    text: thread.summary.clone().unwrap_or_default(),
                });
                Ok(())
            }
            Some(other) => Err(format!(
                "`/context summary {other}`: use `/context summary` or `/context summary edit`"
            )),
        }
    }

    fn show_summary(&mut self) -> Result<(), String> {
        let thread = self.open_view()?;
        let lines = match thread.summary.as_deref() {
            Some(summary) => summary.lines().map(str::to_string).collect(),
            None => vec!["no summary yet; /compact makes one".to_string()],
        };
        self.app.overlay = Some(Overlay::new("Summary", lines));
        Ok(())
    }

    /// `/handoff`: compacts first when there is history but no summary.
    fn handoff_command(&mut self) -> Result<(), String> {
        let thread = self.idle_thread()?;
        if thread.summary.is_none() && !thread.messages.is_empty() {
            self.app
                .transcript
                .notice("compacting before the handoff…".to_string());
            return self.start_then(Job::Compact(None), AfterRun::Handoff);
        }
        self.handoff()
    }

    /// A fresh thread with this thread's scope, goal, model and summary; opens it.
    fn handoff(&mut self) -> Result<(), String> {
        let thread = self.idle_thread()?;
        let (scope, goal, summary) = (
            thread.scope.clone(),
            thread.goal.clone(),
            thread.summary.clone(),
        );
        let source = self
            .open
            .as_ref()
            .ok_or("no thread is open")?
            .header
            .clone();
        let id = Self::new_id();
        let worktree = self.follow_worktree(&id, source.worktree.as_ref())?;
        let header = ThreadHeader {
            id: id.clone(),
            created_ms: Self::now_ms(),
            origin: connor_backend::agent::ThreadOrigin::Forked {
                parent: source.id.clone(),
            },
            worktree,
            ..source.clone()
        };
        let mut fresh = AgentThread::new(id, scope, goal);
        fresh.summary = summary;
        self.store
            .create(&header, &fresh)
            .map_err(|err| err.to_string())?;
        let carried = if fresh.summary.is_some() {
            "summary carried over"
        } else {
            "no summary to carry over"
        };
        let line = format!(
            "handed off {} → new thread {} (scope `{}`, {carried})",
            source.id, header.id, fresh.scope
        );
        let lock = self.lock_thread(&header.id)?;
        self.show(ShowThread {
            lock,
            header,
            thread: fresh,
            saved: 0,
        })?;
        self.app.transcript.notice(line);
        self.move_queue(&source.id)
    }

    /// The user's queued messages of `from` go on in the open thread; what a lead or its
    /// threads queued stays.
    fn move_queue(&mut self, from: &str) -> Result<(), String> {
        let to = self.queue_thread()?;
        let store = ThreadStore::new(&self.root);
        let moved = {
            let queue = ThreadQueue::open(&store);
            let items = queue.items(from).map_err(|err| err.to_string())?;
            let mut moved = 0;
            let of_user = |from| matches!(from, QueuedFrom::User | QueuedFrom::Later);
            for item in items.into_iter().filter(|i| of_user(i.from)) {
                queue
                    .push(&to, NewQueued::new(item.text, item.from))
                    .and_then(|_| queue.remove(from, item.id))
                    .map_err(|err| err.to_string())?;
                moved += 1;
            }
            moved
        };
        self.reload_queue();
        if moved > 0 {
            self.app
                .transcript
                .notice(format!("{moved} queued message(s) came along"));
        }
        Ok(())
    }

    fn save_summary(&mut self, text: &str) -> Result<(), String> {
        let summary = Some(text.trim().to_string()).filter(|s| !s.is_empty());
        let saved = if summary.is_some() {
            "summary saved"
        } else {
            "summary removed"
        };
        self.change_thread("edit the summary", |t| t.summary = summary)?;
        self.app.transcript.notice(saved.to_string());
        Ok(())
    }

    /// Changes the open, idle thread and saves it. Refused while a permission prompt
    /// is open (as `PUT …/context` is).
    pub(in crate::tui::controller) fn change_thread(
        &mut self,
        what: &str,
        change: impl FnOnce(&mut AgentThread),
    ) -> Result<(), String> {
        self.not_running(what)?;
        let open = self.open.as_mut().ok_or("open a thread first")?;
        let thread = open.run.thread_mut().ok_or("a run is in progress")?;
        if thread.pending.is_some() {
            return Err(format!("cannot {what}: answer the permission prompt first"));
        }
        change(thread);
        open.saved = self
            .store
            .save(thread, open.saved)
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Starts `job` and remembers what to do when it ends well.
    fn start_then(&mut self, job: Job, next: AfterRun) -> Result<(), String> {
        self.after_run = Some(next);
        let started = self.start(job);
        if started.is_err() {
            self.after_run = None;
        }
        started
    }

    /// The open thread when no run holds it (for commands that change it).
    fn idle_thread(&self) -> Result<&AgentThread, String> {
        self.not_running("change the thread")?;
        self.open_view()
    }

    /// The open thread to read; during a run it is with the run.
    pub(super) fn open_view(&self) -> Result<&AgentThread, String> {
        let open = self.open.as_ref().ok_or("open a thread first")?;
        open.run
            .thread()
            .ok_or_else(|| "a run is in progress; try again when it ends".to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use connor_backend::agent::{ThreadQueue, ThreadStore};
    use connor_backend::llm::{ModelClient, ModelSettings, Provider};
    use serde_json::json;

    use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
    use crate::tui::system::external::{EditRequest, EditTarget};
    use crate::tui::transcript::Entry;
    use crate::tui::{ScriptedTurn, TuiCommand};

    fn repo() -> connor_backend::scope::TestRepo {
        let dir = connor_backend::scope::TestRepo::new("tui-history");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        dir.canonical()
    }

    /// A controller whose model replies with `texts`, one per call.
    fn controller(root: &Path, texts: &[&str]) -> (Controller, Arc<ModelClient>) {
        let turns: Vec<ScriptedTurn> = texts
            .iter()
            .map(|t| {
                serde_json::from_value(json!({
                    "content": [{ "type": "text", "text": t }], "stop": "end_turn"
                }))
                .unwrap()
            })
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
            compact_at: Some(0),
        });
        (c, client)
    }

    /// Types `line` and presses Enter, like the user.
    fn enter(c: &mut Controller, line: &str) {
        c.app.input.restore(line.to_string());
        c.dispatch(crate::tui::keys::Action::Send);
    }

    async fn settle(c: &mut Controller) {
        while c.app.status.running {
            assert!(c.next().await, "bridge closed during a run");
        }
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

    fn open_id(c: &Controller) -> String {
        c.app.status.thread_id.clone().unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn compact_with_focus_then_summary_and_handoff() {
        let root = repo();
        let (mut c, client) = controller(&root, &["one", "two", "SUMMARY: kept the API", "x"]);
        enter(&mut c, "first task about the API");
        settle(&mut c).await;
        enter(&mut c, "second task");
        settle(&mut c).await;

        // `/compact <focus>`: the focus reaches the summary prompt; the summary shows.
        enter(&mut c, "/compact keep the API decisions");
        assert!(c.app.status.running, "compaction runs in the background");
        settle(&mut c).await;
        let ModelClient::Scripted(scripted) = client.as_ref() else {
            unreachable!()
        };
        let summary_call = format!("{:?}", scripted.requests()[2].messages);
        assert!(summary_call.contains("FOCUS (from the user): keep the API decisions"));
        let overlay = c.app.overlay.take().unwrap();
        assert_eq!(overlay.title, "Summary");
        assert_eq!(overlay.lines, ["SUMMARY: kept the API"]);
        assert!(notices(&c).contains("compacted: ~"), "{}", notices(&c));

        // `/context summary` shows it; `/context summary edit` opens the in-app editor and saves the result.
        enter(&mut c, "/context summary");
        assert_eq!(
            c.app.overlay.take().unwrap().lines,
            ["SUMMARY: kept the API"]
        );
        enter(&mut c, "/context summary edit");
        let request = c.take_edit().unwrap();
        assert_eq!(
            request,
            EditRequest {
                target: EditTarget::Summary,
                text: "SUMMARY: kept the API".into(),
            }
        );
        c.finish_edit(&request, Ok("edited summary\n".into()));
        let old = open_id(&c);
        let (_, saved, _) = ThreadStore::new(&root).load(&old).unwrap();
        assert_eq!(saved.summary.as_deref(), Some("edited summary"));

        // `/handoff`: a fresh child thread with the summary, open and selected.
        enter(&mut c, "/handoff");
        let new = open_id(&c);
        assert_ne!(new, old);
        let (header, fresh, _) = ThreadStore::new(&root).load(&new).unwrap();
        assert_eq!(header.origin.parent(), Some(old.as_str()));
        assert_eq!(fresh.summary.as_deref(), Some("edited summary"));
        assert_eq!((fresh.scope.as_str(), fresh.goal.as_str()), ("a", "g"));
        assert!(fresh.messages.is_empty());
        assert_eq!(c.app.status.thread_id.as_deref(), Some(new.as_str()));
        assert!(notices(&c).contains("summary carried over"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn handoff_without_a_summary_compacts_first() {
        let root = repo();
        let (mut c, _) = controller(&root, &["one", "two", "SUMMARY", "x"]);
        enter(&mut c, "first");
        settle(&mut c).await;
        enter(&mut c, "second");
        settle(&mut c).await;
        let old = open_id(&c);
        enter(&mut c, "/handoff");
        assert!(c.app.status.running, "compacts before the handoff");
        settle(&mut c).await;
        let new = open_id(&c);
        assert_ne!(new, old);
        let (_, fresh, _) = ThreadStore::new(&root).load(&new).unwrap();
        assert_eq!(fresh.summary.as_deref(), Some("SUMMARY"));
    }

    /// A thread with two turns, so there is history to compact.
    async fn two_turns(root: &Path) -> Controller {
        let (mut c, _) = controller(root, &["one", "two", "SUMMARY", "x", "y"]);
        enter(&mut c, "first");
        settle(&mut c).await;
        enter(&mut c, "second");
        settle(&mut c).await;
        c
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_compaction_makes_no_handoff() {
        let root = repo();
        let mut c = two_turns(&root).await;
        let old = open_id(&c);
        enter(&mut c, "/handoff");
        c.dispatch(crate::tui::keys::Action::Cancel);
        settle(&mut c).await;
        assert_eq!(open_id(&c), old, "{}", notices(&c));
        assert_eq!(ThreadStore::new(&root).summaries().unwrap().len(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_queued_during_a_handoff_goes_to_the_new_thread() {
        let root = repo();
        let mut c = two_turns(&root).await;
        let old = open_id(&c);
        enter(&mut c, "/handoff");
        enter(&mut c, "go on with the tests");
        enter(&mut c, "/queue add then lint");
        settle(&mut c).await;
        assert_ne!(open_id(&c), old);
        assert!(notices(&c).contains("2 queued message(s) came along"));
        let sent = Entry::User("go on with the tests".into());
        assert!(c.app.transcript.entries.contains(&sent));
        let store = ThreadStore::new(&root);
        assert!(ThreadQueue::open(&store).items(&old).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_queued_run_keeps_the_open_window() {
        let root = repo();
        let mut c = two_turns(&root).await;
        enter(&mut c, "/compact");
        enter(&mut c, "go on");
        settle(&mut c).await;
        assert!(c.app.queue.is_empty(), "the queued message ran");
        let title = c.app.overlay.as_ref().map(|o| o.title.as_str());
        assert_eq!(title, Some("Summary"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn text_for_the_next_message_is_added_edited_and_removed() {
        let root = repo();
        let (mut c, _) = controller(&root, &["ok"]);
        // No thread yet: a note starts one, like sending does.
        c.add_context("the API is v2").unwrap();
        c.add_context("keep it small").unwrap();
        let id = open_id(&c);
        let notes = || {
            let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
            thread.pending_context()
        };
        assert_eq!(notes().as_deref(), Some("the API is v2\n\nkeep it small"));

        // Enter opens it; saving twice does not add twice.
        enter(&mut c, "/context");
        c.app.sheet.as_mut().unwrap().select("notes");
        c.sheet_pick().unwrap();
        let request = c.take_edit().unwrap();
        assert_eq!(request.target, EditTarget::Context);
        assert_eq!(request.text, "the API is v2\n\nkeep it small");
        for _ in 0..2 {
            c.finish_edit(&request, Ok("the API is v3\n".into()));
        }
        assert_eq!(notes().as_deref(), Some("the API is v3"));

        // x removes it.
        enter(&mut c, "/context");
        c.app.sheet.as_mut().unwrap().select("notes");
        c.context_remove().unwrap();
        assert_eq!(notes(), None);
        assert!(notices(&c).contains("no note goes with your next message"));

        // Words after the command open the list and are not lost.
        enter(&mut c, "/context the API is v4");
        assert!(c.app.sheet.is_some());
        assert_eq!(c.app.input.text(), "the API is v4");
        assert_eq!(notes(), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mutating_history_commands_wait_for_the_run() {
        let root = repo();
        let (mut c, _) = controller(&root, &["ok"]);
        enter(&mut c, "hello");
        assert!(c.app.status.running);
        for line in ["/compact", "/handoff"] {
            enter(&mut c, line);
            assert!(
                c.app
                    .flash
                    .as_deref()
                    .is_some_and(|f| f.contains("a run is in progress")),
                "{line}: {:?}",
                c.app.flash
            );
            c.app.input.take();
        }
        // Read-only commands parse during a run; changes are refused.
        let refused = c.add_context("x").unwrap_err();
        assert!(refused.contains("during a run"), "{refused}");
        c.app.input.take();
        enter(&mut c, "/context summary edit");
        assert!(c.take_edit().is_none());
        settle(&mut c).await;
    }
}
