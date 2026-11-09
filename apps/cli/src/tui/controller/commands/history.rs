//! History group (#267): compact, summary, handoff, context; `/copy` and `/export` run in
//! `share.rs`.

use connor_backend::agent::{AgentThread, ThreadHeader};
use connor_backend::commands::ParsedCommand;

use super::Controller;
use crate::tui::bridge::Job;
use crate::tui::controller::AfterRun;
use crate::tui::controller::ShowThread;
use crate::tui::external::{EditRequest, EditTarget};
use crate::tui::state::Overlay;

/// What `/context [add <text> | clear]` asks for.
#[derive(Debug, PartialEq, Eq)]
enum ContextAction<'a> {
    View,
    /// `None`: no text given; the terminal opens `$EDITOR`.
    Add(Option<&'a str>),
    Clear,
}

impl<'a> ContextAction<'a> {
    fn parse(arg: Option<&'a str>) -> Result<Self, String> {
        let arg = arg.map_or("", str::trim);
        let (word, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
        let rest = rest.trim();
        match word {
            "" => Ok(Self::View),
            "add" => Ok(Self::Add((!rest.is_empty()).then_some(rest))),
            "clear" if rest.is_empty() => Ok(Self::Clear),
            _ => Err(format!(
                "`/context {arg}`: use `/context`, `/context add <text>` or `/context clear`"
            )),
        }
    }
}

impl Controller {
    pub(super) fn history_command(&mut self, cmd: &ParsedCommand) -> Result<(), String> {
        match cmd.name() {
            "compact" => self.compact_now(cmd.arg(0)),
            "summary" => self.summary_command(cmd.arg(0)),
            "handoff" => self.handoff_command(),
            "context" => self.context_command(cmd.arg(0)),
            "copy" => self.copy_reply(cmd.arg(0)),
            "export" => self.export_thread(&cmd.args),
            _ => Err(Self::not_wired(cmd)),
        }
    }

    /// The edit the main loop should run in `$EDITOR` now, if any.
    pub fn take_edit(&mut self) -> Option<EditRequest> {
        self.edit.take()
    }

    /// Saves the text from `$EDITOR` (or reports why the editor failed).
    pub fn finish_edit(&mut self, request: &EditRequest, text: Result<String, String>) {
        let result = text.and_then(|text| match &request.target {
            EditTarget::Summary => self.save_summary(&text),
            EditTarget::Context => self.add_context(&text),
            EditTarget::Spec { folder } => self.save_spec(folder, &text),
        });
        if let Err(reason) = result {
            self.app.transcript.notice(reason);
        }
    }

    /// Called by `finish` when a run ends; runs what `/compact` or `/handoff` left.
    pub(in crate::tui::controller) fn after_history_job(&mut self, ok: bool) {
        let Some(next) = self.after_run.take().filter(|_| ok) else {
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

    fn summary_command(&mut self, arg: Option<&str>) -> Result<(), String> {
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
                "`/summary {other}`: use `/summary` or `/summary edit`"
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
        Ok(())
    }

    fn context_command(&mut self, arg: Option<&str>) -> Result<(), String> {
        match ContextAction::parse(arg)? {
            ContextAction::View => {
                self.app.overlay = None;
                self.toggle_context();
                Ok(())
            }
            ContextAction::Add(Some(text)) => self.add_context(text),
            ContextAction::Add(None) => {
                self.not_running("add context")?;
                self.edit = Some(EditRequest {
                    target: EditTarget::Context,
                    text: String::new(),
                });
                Ok(())
            }
            ContextAction::Clear => {
                self.change_thread("clear the context", |t| t.replace_context(""))?;
                self.app
                    .transcript
                    .notice("pending context removed".to_string());
                Ok(())
            }
        }
    }

    /// Adds a `[context]` note to the next message (after any note already there).
    /// Starts a thread when none is open, as sending does.
    fn add_context(&mut self, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("no context added: the text is empty".to_string());
        }
        self.not_running("add context")?;
        if self.open.is_none() {
            self.new_thread(None)?;
        }
        self.change_thread("add context", |t| t.add_context(text))?;
        self.app
            .transcript
            .notice("context added to your next message (/context shows it)".to_string());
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
        let thread = open.thread.as_mut().ok_or("a run is in progress")?;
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
    fn open_view(&self) -> Result<&AgentThread, String> {
        let open = self.open.as_ref().ok_or("open a thread first")?;
        open.thread
            .as_ref()
            .ok_or_else(|| "a run is in progress; try again when it ends".to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use connor_backend::agent::ThreadStore;
    use connor_backend::llm::{ModelClient, ModelSettings, Provider};
    use serde_json::json;

    use super::ContextAction;
    use crate::tui::controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
    use crate::tui::external::{EditRequest, EditTarget};
    use crate::tui::transcript::Entry;
    use crate::tui::{ScriptedTurn, TuiCommand};

    fn repo() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-tui-history-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        dir.canonicalize().unwrap()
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
                worktree: false,
            },
            clients: ClientSource::Fixed(client.clone()),
            max_steps: 10,
            compact_at_tokens: 0,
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

    #[test]
    fn context_arguments_parse() {
        assert_eq!(ContextAction::parse(None), Ok(ContextAction::View));
        assert_eq!(ContextAction::parse(Some("  ")), Ok(ContextAction::View));
        assert_eq!(
            ContextAction::parse(Some("add  the API is v2 ")),
            Ok(ContextAction::Add(Some("the API is v2")))
        );
        assert_eq!(
            ContextAction::parse(Some("add")),
            Ok(ContextAction::Add(None))
        );
        assert_eq!(
            ContextAction::parse(Some("clear")),
            Ok(ContextAction::Clear)
        );
        assert!(ContextAction::parse(Some("clear all")).is_err());
        assert!(ContextAction::parse(Some("drop")).is_err());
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

        // `/summary` shows it; `/summary edit` asks for $EDITOR and saves the result.
        enter(&mut c, "/summary");
        assert_eq!(
            c.app.overlay.take().unwrap().lines,
            ["SUMMARY: kept the API"]
        );
        enter(&mut c, "/summary edit");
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
        assert_eq!(c.app.selected_thread(), Some(new.as_str()));
        assert!(notices(&c).contains("summary carried over"));
        let _ = std::fs::remove_dir_all(&root);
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
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn context_add_view_and_clear() {
        let root = repo();
        let (mut c, _) = controller(&root, &["ok"]);
        // No thread yet: `/context add` starts one, like sending does.
        enter(&mut c, "/context add the API is v2");
        enter(&mut c, "/context add keep it small");
        let id = open_id(&c);
        let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
        assert_eq!(
            thread.pending_context().as_deref(),
            Some("the API is v2\n\nkeep it small")
        );

        // `/context` shows the pending notes.
        enter(&mut c, "/context");
        let view = c.app.overlay.take().unwrap().lines.join("\n");
        assert!(view.contains("  the API is v2"), "{view}");

        // `/context add` with no text opens $EDITOR; an empty result adds nothing.
        enter(&mut c, "/context add");
        let request = c.take_edit().unwrap();
        assert_eq!(request.target, EditTarget::Context);
        c.finish_edit(&request, Ok("  ".into()));
        assert!(notices(&c).contains("no context added"));

        enter(&mut c, "/context clear");
        let (_, thread, _) = ThreadStore::new(&root).load(&id).unwrap();
        assert_eq!(thread.pending_context(), None);

        // Wrong words stay in the input with a footer error.
        enter(&mut c, "/context drop");
        assert!(
            c.app
                .flash
                .as_deref()
                .is_some_and(|f| f.contains("/context clear"))
        );
        assert_eq!(c.app.input.text(), "/context drop");
        let _ = std::fs::remove_dir_all(&root);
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
        enter(&mut c, "/context add x");
        assert!(
            c.app
                .flash
                .as_deref()
                .is_some_and(|f| f.contains("during a run"))
        );
        c.app.input.take();
        enter(&mut c, "/summary edit");
        assert!(c.take_edit().is_none());
        settle(&mut c).await;
        let _ = std::fs::remove_dir_all(&root);
    }
}
