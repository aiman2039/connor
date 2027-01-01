//! Applies actions and bridge messages to the view state and the saved threads.
//! Slash commands run in [`commands`].

#[cfg(test)]
mod cli_tests;
mod commands;
mod context_kept;
mod context_rows;
mod embedded;
mod input;
mod mention;
mod panel;
mod paste;
mod reading;
#[cfg(test)]
mod reopen_tests;
mod run_state;
#[cfg(test)]
mod run_tests;
mod views;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use connor_backend::acp::client::CliOneShot;
use connor_backend::agent::{
    AgentEvent, AgentRunner, AgentThread, CliStates, Decision, FallbackChoice, ForgeItem,
    ForgeStart, ForkHelpers, ForkInput, Gh, HookHelpers, ImportedThreadModel, LegacyThreadImport,
    ModelFallback, NewWorktree, PromptParts, ProposalHelpers, RunCancel, RunEnd, ThreadHeader,
    ThreadHost, ThreadLock, ThreadRunStatus, ThreadStore, ThreadSummary, ThreadWorktree,
    WorktreeHelpers,
};
use connor_backend::check::ComponentFindings;
use connor_backend::commands::{CommandHelpers, CommandLine, ShellHelpers, Surface};
use connor_backend::config::{HarnessConfig, LayeredSettings};
use connor_backend::llm::{
    ApiAccount, ModelClient, ModelPool, ModelSettings, Provider, SystemHost,
};
use connor_backend::scip::ScipIndex;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::runtime::Handle;

use super::bridge::{Bridge, BridgeInput, BridgeMsg, CliRunInput, Finished, Job, RunInput};
use super::history::{InputHistory, Recall};
use super::host::{HostInput, TuiThreads};
use super::keys::{Action, View};
use super::queue::RunOutcome;
use super::state::{App, Popup, Startup};
use super::swarm::activity::WorkerBeat;
use super::system::clipboard::{ClipboardBackend, SystemClipboard};
use super::system::external::EditRequest;
use super::system::recovery::Unsaved;
use super::transcript::{Entry, StepView, TokenUse, Transcript};
use crate::notify::TerminalNotify;
use run_state::{CancelCause, Quit, RunState};

pub use run_state::UiEnd;

/// Lines a page key moves.
const PAGE: isize = 10;
/// Lines that one notch of the mouse wheel scrolls.
const WHEEL: isize = 3;

/// How new threads start.
pub struct NewThreadDefaults {
    /// Repo-relative, normalized.
    pub scope: String,
    pub goal: String,
    pub settings: ModelSettings,
    /// The instance `model.provider` names (`openrouter:work`, `cli:<id>`, #669): new
    /// threads start on it until `/model` picks another default.
    pub instance: Option<connor_backend::llm::DefaultProvider>,
    /// Give each new thread its own git worktree (when the root is a git top-level).
    pub worktree: bool,
}

/// Where model clients come from.
pub enum ClientSource {
    /// Each thread's saved provider and model, with this effort.
    Provider { effort: String },
    /// One client for every thread (scripted runs).
    Fixed(Arc<ModelClient>),
}

pub struct ControllerInput {
    pub handle: Handle,
    /// Canonical repo root.
    pub root: PathBuf,
    pub defaults: NewThreadDefaults,
    pub clients: ClientSource,
    pub max_steps: usize,
    pub compact_at_tokens: u64,
}

/// What to do when the current run ends well, not cancelled (set by `/compact` and
/// `/handoff`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterRun {
    ShowSummary,
    Handoff,
}

/// Input for [`Controller::show`].
struct ShowThread {
    lock: ThreadLock,
    header: ThreadHeader,
    thread: AgentThread,
    saved: usize,
}

/// Provider, model and effort.
type NewThreadModel = (String, String, Option<String>);

/// A new thread whose worktree is made on a worker, so the TUI stays responsive.
struct Starting {
    first_message: Option<String>,
    rx: std::sync::mpsc::Receiver<Result<ShowThread, String>>,
    /// The transcript entries at the start: later notices move into the new thread.
    notes_from: usize,
    /// The effort `/effort` set while the thread was starting.
    effort: Option<String>,
    /// It is the lead of this new fleet.
    fleet: Option<connor_backend::agent::FleetPlan>,
}

/// The thread on screen; [`RunState`] says whether a run holds it.
struct OpenThread {
    ready: Option<super::bridge::ReadyCli>,
    /// Keeps other processes from writing this thread while it is open here.
    lock: ThreadLock,
    header: ThreadHeader,
    run: RunState,
    saved: usize,
    thread_root: PathBuf,
    client: Result<Arc<ModelClient>, String>,
}

pub struct Controller {
    pub app: App,
    root: PathBuf,
    store: ThreadStore,
    defaults: NewThreadDefaults,
    /// The model of the CLI instance in `defaults`; `None`: the tool chooses.
    tool_model: Option<String>,
    /// The effort `/effort` chose for the next new thread on a CLI instance.
    tool_effort: Option<String>,
    /// Where `/model` and `/effort` save the defaults for the next start; `None` in tests.
    settings_home: Option<PathBuf>,
    /// Clients per provider and effort; its default effort is the one from the command line.
    models: Arc<ModelPool>,
    /// Runs lead threads' children in this process (#657).
    threads: Arc<TuiThreads>,
    /// Changes when a child run here starts or ends; the thread list is read again.
    thread_changes: tokio::sync::watch::Receiver<u64>,
    /// The view and the draft a command line took the place of (`/` in Changes, "Rename");
    /// they come back when it is run or dropped.
    held: Option<(View, String)>,
    /// What the next new thread leaves out of its context, and its pinned files.
    draft_parts: PromptParts,
    /// The run in progress stated a new plan.
    new_plan: bool,
    /// The context list waits for [`BridgeMsg::PackRead`].
    reading_pack: bool,
    /// What a blocked thread waits for, by its id and the time it was saved.
    waits: HashMap<String, (u64, String)>,
    compact_at_tokens: u64,
    bridge: Bridge,
    open: Option<OpenThread>,
    /// Shared with the open thread's `cancel`; set by Esc / Ctrl+C during a run.
    cancel: RunCancel,
    /// The decision a CLI thread's run waits for (its agent asked inside the run).
    live_ask: Option<tokio::sync::oneshot::Sender<Decision>>,
    quit: Quit,
    /// The in-app editor's unsaved text, for an end of the process while it is open.
    unsaved: Unsaved,
    /// `/check` running on a background thread.
    check: Option<std::sync::mpsc::Receiver<Result<ComponentFindings, String>>>,
    /// Code index for `/check`, kept between runs.
    scip: Arc<ScipIndex>,
    /// `/mcp restart` running on the runtime.
    mcp_restart: Option<commands::McpRestart>,
    init: commands::InitState,
    /// `/review` and `/bisect`: jobs on the runtime and what they returned.
    review: commands::ReviewJobs,
    fleet: commands::FleetJobs,
    /// Every model of each provider and agent CLI, for `/model`.
    lists: commands::ModelLists,
    /// Sent messages and commands (↑ ↓, Ctrl+R).
    history: InputHistory,
    /// ↑ ↓ browsing state.
    recall: Option<Recall>,
    /// Ctrl+G: the text the main loop should open in `$EDITOR`.
    editor_request: Option<String>,
    after_run: Option<AfterRun>,
    /// The text that opens in the in-app editor next (see [`Controller::take_edit`]).
    edit: Option<EditRequest>,
    /// The `@` picker's file list and the root it came from (read once per mention).
    files: Option<(PathBuf, Vec<String>)>,
    /// Esc closed the `@` picker at this byte index; typing elsewhere opens it again.
    mention_closed: Option<usize>,
    /// Ctrl+S drafts, newest last.
    stash: Vec<String>,
    /// The last key was Esc on an empty input (a second one opens `/rewind`).
    esc_armed: bool,
    /// Ctrl+L / Ctrl+Z for the main loop.
    redraw: bool,
    suspend: bool,
    clipboard: Box<dyn ClipboardBackend>,
    /// `/login`: the provider and the key typed so far. Only here: never on screen, in the
    /// input, the history or a log; cleared on save or cancel.
    secret: Option<commands::SecretInput>,
    /// `/archive show`: the thread list includes archived threads.
    show_archived: bool,
    /// When the thread list was last read; it is read again every [`LIST_REFRESH`] so
    /// threads run by other processes show their state.
    listed_at: std::time::Instant,
    /// The changed files of the workers, counted on another thread now.
    counting: Option<std::sync::mpsc::Receiver<HashMap<String, usize>>>,
    /// Git and the thread logs, read on another thread now.
    reading: reading::Reading,
    /// The save of each worker that was counted last.
    counted: HashMap<String, u64>,
    /// The terminal has focus (no focus reports = focused).
    focused: bool,
    /// Each listed thread's state at the last read; `None` before the first read.
    statuses: Option<HashMap<String, ThreadRunStatus>>,
    /// When the run in progress here last sent an event; `None` without a run.
    heartbeat: Option<WorkerBeat>,
    /// `/worktree apply`: the thread and the preview that `/worktree apply confirm` applies.
    apply_preview: Option<(String, connor_backend::agent::ApplyPreview)>,
    /// A new thread being set up on a worker.
    starting: Option<Starting>,
}

/// How often the thread list is read again without a change here.
const LIST_REFRESH: std::time::Duration = std::time::Duration::from_secs(5);

impl Controller {
    pub fn new(input: ControllerInput) -> Self {
        let ControllerInput {
            handle,
            root,
            defaults,
            clients,
            max_steps,
            compact_at_tokens,
        } = input;
        LegacyThreadImport::run(
            &root,
            &ImportedThreadModel {
                provider: defaults.settings.provider,
                model: defaults.settings.model.clone(),
            },
        );
        let config = Arc::new(HarnessConfig::default());
        // A scripted run asks no provider and starts no agent CLI.
        let lists = commands::ModelLists::new(matches!(clients, ClientSource::Provider { .. }));
        let models = Arc::new(Self::pool(clients));
        let threads = Arc::new(TuiThreads::new(HostInput {
            handle: handle.clone(),
            root: root.clone(),
            config: config.clone(),
            models: Arc::clone(&models),
            max_steps,
            compact_at_tokens,
            worktree: defaults.worktree,
        }));
        let thread_changes = threads.changes();
        let bridge = Bridge::new(BridgeInput {
            handle,
            root: root.clone(),
            config,
            max_steps,
            compact_at_tokens,
            threads: Arc::clone(&threads),
        });
        let unsaved = Unsaved::new(&root);
        let tool_model = match &defaults.instance {
            Some(connor_backend::llm::DefaultProvider::Cli(_)) => {
                LayeredSettings::var("CONNOR_MODEL").filter(|model| !model.trim().is_empty())
            }
            _ => None,
        };
        let settings_home = LayeredSettings::global()
            .and_then(LayeredSettings::home)
            .map(std::path::Path::to_path_buf);
        let mut controller = Self {
            app: App {
                transcript: Transcript {
                    steps: StepView::parse(LayeredSettings::var("CONNOR_STEPS").as_deref()),
                    ..Transcript::default()
                },
                ..App::default()
            },
            history: InputHistory::load(&root),
            recall: None,
            editor_request: None,
            store: ThreadStore::new(&root),
            root,
            defaults,
            tool_model,
            tool_effort: None,
            settings_home,
            models,
            threads,
            thread_changes,
            held: None,
            new_plan: false,
            draft_parts: PromptParts::default(),
            reading_pack: false,
            waits: HashMap::new(),
            compact_at_tokens,
            bridge,
            open: None,
            cancel: RunCancel::new(),
            live_ask: None,
            quit: Quit::No,
            unsaved,
            check: None,
            scip: Arc::new(ScipIndex::new()),
            mcp_restart: None,
            init: commands::InitState::default(),
            review: commands::ReviewJobs::default(),
            fleet: commands::FleetJobs::default(),
            lists,
            after_run: None,
            edit: None,
            files: None,
            mention_closed: None,
            stash: Vec::new(),
            esc_armed: false,
            apply_preview: None,
            starting: None,
            redraw: false,
            suspend: false,
            clipboard: Box::new(SystemClipboard),
            secret: None,
            show_archived: false,
            listed_at: std::time::Instant::now(),
            counting: None,
            reading: reading::Reading::default(),
            counted: HashMap::new(),
            focused: true,
            statuses: None,
            heartbeat: None,
        };
        controller.app.status = controller.status();
        controller.refresh_threads();
        controller
    }

    /// Replaces the system clipboard (tests).
    #[cfg(test)]
    pub fn set_clipboard(&mut self, clipboard: Box<dyn ClipboardBackend>) {
        self.clipboard = clipboard;
    }

    /// The runs of this process, for a signal that ends it.
    pub fn threads(&self) -> Arc<TuiThreads> {
        Arc::clone(&self.threads)
    }

    /// The editor's unsaved text, for the end of the process.
    pub fn unsaved(&self) -> Unsaved {
        self.unsaved.clone()
    }

    /// Set once the user quit and no run is left to save (the lead's children too), or the
    /// runs that are left do not stop.
    pub fn ended(&self) -> Option<UiEnd> {
        let busy = self.app.status.running || self.threads.running() > 0;
        self.quit.end(busy, std::time::Instant::now())
    }

    fn not_quitting(&self) -> Result<(), String> {
        if self.quit.asked() {
            return Err("Connor is quitting and starts nothing new".to_string());
        }
        Ok(())
    }

    pub fn dispatch(&mut self, action: Action) {
        self.app.flash = None;
        if action != Action::QuitAsk {
            self.app.quit_armed = false;
        }
        let esc_armed = std::mem::take(&mut self.esc_armed);
        let before = self.app.transcript.entries.len();
        let typed = action == Action::Send || !self.app.input.text().is_empty();
        let result = self.apply(action, esc_armed);
        // Nothing is typed any more (sent or deleted): what waits for the user comes back.
        // Its guard time starts now, so a second Enter does not answer it.
        if typed
            && self.app.input.text().is_empty()
            && let Some(request) = &mut self.app.request
        {
            request.come_back();
        }
        let covered = self.app.chat_covered();
        match result {
            Err(reason) if covered => self.app.flash = Some(reason),
            Err(reason) => self.app.transcript.notice(reason),
            // The conversation is not on screen, so the bottom line says it.
            Ok(()) if covered && self.app.flash.is_none() => {
                self.app.flash = self.new_notice(before);
            }
            Ok(()) => {}
        }
        if !matches!(action, Action::MentionUp | Action::MentionDown) {
            self.refresh_mention();
        }
        // The recent threads are on screen only while the user moves in them.
        if !matches!(
            action,
            Action::RecentUp | Action::RecentDown | Action::RecentOpen
        ) {
            self.app.recent_cursor = None;
        }
    }

    /// One notch of the mouse wheel; negative = up. It never touches the message.
    pub fn wheel(&mut self, notch: isize) {
        if self.embedded_open() {
            let code = if notch < 0 {
                KeyCode::Up
            } else {
                KeyCode::Down
            };
            for _ in 0..WHEEL {
                self.embedded_key(KeyEvent::new(code, KeyModifiers::NONE));
            }
        } else {
            self.app.wheel(notch, WHEEL);
        }
    }

    /// Applies every bridge message that arrived.
    /// True when the screen can have changed.
    pub fn drain(&mut self) -> bool {
        let working = self.working();
        // What the run says does not move the lines that the user scrolled up to.
        let mut held = None;
        let mut changed = false;
        while let Some(msg) = self.bridge.try_recv() {
            held = held.or_else(|| self.app.held_line());
            self.handle(msg);
            changed = true;
        }
        if let Some(line) = held {
            self.app.hold_line(line);
        }
        self.poll_check();
        self.poll_mcp_restart();
        self.poll_init();
        self.poll_start();
        if let Some(start) = &self.app.startup
            && let Some(rx) = &start.connected
            && (start.queued && (start.ready() || !self.app.status.running)
                || !start.ready() && rx.has_changed().is_err()
                || !start.queued && self.open.as_ref().is_none_or(|open| open.ready.is_none()))
        {
            self.app.startup = None;
            changed = true;
        }
        self.poll_review();
        self.poll_fleet();
        self.poll_models();
        self.poll_workers();
        changed |= self.poll_reading();
        let now = std::time::Instant::now();
        if let (Some(beat), Some(_)) = (self.heartbeat.as_mut(), &self.live_ask) {
            // Waiting for the user's answer is not a stall.
            beat.touch(now);
        }
        let beat = self.heartbeat.as_ref();
        self.app.status.stalled_secs = beat.and_then(|beat| beat.stalled_secs(now));
        self.app.status.activity = beat.map(|beat| beat.activity(now));
        let children_changed = self.thread_changes.has_changed().unwrap_or(false);
        if children_changed {
            self.thread_changes.mark_unchanged();
        }
        if children_changed || self.listed_at.elapsed() >= LIST_REFRESH {
            self.listed_at = now;
            self.reread_branch();
            self.reread_threads();
            if self.app.status.running || self.app.view == View::Changes {
                self.reread_changes();
            }
            changed = true;
        }
        changed || working != self.working()
    }

    /// Something works that can change the screen without a key: a run, or a task whose
    /// result is polled.
    pub fn working(&self) -> bool {
        self.app.status.running
            || self.threads.running() > 0
            || self.check.is_some()
            || self.mcp_restart.is_some()
            || self.counting.is_some()
            || self.reading.busy()
            || matches!(self.init, commands::InitState::Asking(_))
            || self.review.busy()
            || self.fleet.busy()
            || self.starting.is_some()
            || self
                .app
                .startup
                .as_ref()
                .is_some_and(|start| !start.ready())
    }

    /// Opens a new thread once its worktree is ready.
    fn poll_start(&mut self) {
        let Some(starting) = &self.starting else {
            return;
        };
        let result = match starting.rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("the thread setup stopped before it ended".to_string())
            }
        };
        let Some(Starting {
            notes_from,
            effort,
            first_message,
            fleet,
            ..
        }) = self.starting.take()
        else {
            return;
        };
        let carried: Vec<Entry> = self
            .app
            .transcript
            .entries
            .get(notes_from..)
            .map_or_default(|entries| {
                entries
                    .iter()
                    .filter(|entry| matches!(entry, Entry::Notice(_)))
                    .cloned()
                    .collect()
            });
        self.app.flash = None;
        let opened = result.and_then(|mut input| {
            if let Some(effort) = effort {
                input.header.effort = Some(effort);
            }
            self.show(input)
        });
        let sent = opened.and_then(|()| {
            for entry in carried {
                self.app.transcript.push(entry);
            }
            if let Some(text) = &first_message {
                self.send(text.clone())?;
            }
            if let Some(plan) = &fleet {
                self.begin_fleet(plan)?;
            }
            Ok(())
        });
        if let Err(err) = sent {
            self.app.startup = None;
            self.app
                .transcript
                .notice(format!("cannot start the thread: {err}"));
            if let Some(mut text) = first_message {
                if !self.app.input.text().is_empty() {
                    text.push('\n');
                    text.push_str(self.app.input.text());
                }
                self.app.input.restore(text);
            }
        }
    }

    /// Waits for one bridge message and applies it (tests).
    #[cfg(test)]
    pub async fn next(&mut self) -> bool {
        match self.bridge.recv().await {
            Some(msg) => {
                self.handle(msg);
                true
            }
            None => false,
        }
    }

    pub fn handle(&mut self, msg: BridgeMsg) {
        if let (BridgeMsg::Event(event), Some(beat)) = (&msg, self.heartbeat.as_mut()) {
            beat.note(event, std::time::Instant::now());
        }
        match msg {
            BridgeMsg::Event(AgentEvent::Todo { items }) => self.app.todos = items,
            BridgeMsg::Event(event) => {
                self.app.transcript.apply(&event);
                if let AgentEvent::Proposal { proposal } = &event {
                    self.new_plan = proposal.is_some();
                }
                // The run took a queued message, or a hook dropped it.
                if matches!(
                    event,
                    AgentEvent::UserMessage { .. } | AgentEvent::Hook { .. }
                ) {
                    self.reload_queue();
                    // "Connor reads it after this step" is over.
                    self.app.flash = None;
                }
            }
            BridgeMsg::Finished(finished) => self.finish(*finished),
            BridgeMsg::Crashed(reason) => self.crashed(&reason),
            BridgeMsg::AgentState => self.app.status = self.status(),
            BridgeMsg::PackRead => self.pack_read(),
            BridgeMsg::Ask { approval, reply } => {
                self.set_request(Some(approval));
                self.live_ask = Some(reply);
                self.refresh_threads();
                if !self.focused {
                    let goal = self.open.as_ref().map_or("", |o| o.header.goal.as_str());
                    TerminalNotify::run_ended(goal, true);
                }
            }
        }
    }

    /// Opens the thread `id` from the store.
    pub fn open_thread(&mut self, id: &str) -> Result<(), String> {
        self.not_running("open another thread")?;
        let lock = self.lock_thread(id)?;
        let (header, thread, saved) = self.store.load(id).map_err(|err| err.to_string())?;
        self.store.mark_seen(id);
        self.show(ShowThread {
            lock,
            header,
            thread,
            saved,
        })
    }

    /// The writer lock for `id`. The thread that is already open here keeps its own.
    fn lock_thread(&self, id: &str) -> Result<ThreadLock, String> {
        match &self.open {
            Some(open) if open.header.id == id => open.lock.share().map_err(|err| err.to_string()),
            _ => self.store.lock(id).map_err(|err| err.to_string()),
        }
    }

    fn apply(&mut self, action: Action, esc_armed: bool) -> Result<(), String> {
        match action {
            Action::Quit => self.quit(),
            Action::QuitAsk => self.quit_ask(),
            Action::ClearInput => self.clear_input(),
            Action::Cancel => self.cancel_run(CancelCause::User),
            Action::NextView => self.next_view(),
            Action::Back => self.back(),
            Action::TogglePlan => self.toggle_plan()?,
            Action::ToggleOutput => {
                let steps = self.app.transcript.steps.next();
                self.app.transcript.steps = steps;
                self.app.flash = Some(steps.says().to_string());
            }
            Action::Up => self.app.move_cursor(-1),
            Action::Down => self.app.move_cursor(1),
            Action::PageUp => self.app.page(-PAGE),
            Action::PageDown => self.app.page(PAGE),
            Action::Open => match self.app.selected_thread() {
                // Its run holds it: what can be done with it instead.
                Some(id) if self.threads.is_running(&id) => self.thread_menu(),
                Some(id) => self.go_to_thread(&id)?,
                None if self.app.on_new_fleet() => self.new_fleet()?,
                None => self.leave_thread()?,
            },
            Action::ThreadMenu => self.thread_menu(),
            Action::ThreadType(c) => self.filter_threads(Some(c)),
            Action::ThreadErase => self.filter_threads(None),
            Action::FileMenu => self.file_menu()?,
            Action::OpenMenu => self.open_menu(),
            Action::RecentUp => self.app.move_recent(-1),
            Action::RecentDown => self.app.move_recent(1),
            Action::RecentOpen => {
                let recents = self.app.recents();
                let picked = self.app.recent_cursor.and_then(|at| recents.get(at));
                if let Some(id) = picked.map(|row| row.id.clone()) {
                    self.go_to_thread(&id)?;
                }
            }
            Action::CloseOverlay => self.close_overlay(),
            Action::OverlayPick => self.overlay_pick()?,
            Action::SheetClose => self.sheet_close()?,
            Action::SheetPick => self.sheet_pick()?,
            Action::SheetLeft => self.sheet_side(-1)?,
            Action::SheetRight => self.sheet_side(1)?,
            Action::SheetToggle => self.context_toggle()?,
            Action::SheetRemove => self.context_remove()?,
            Action::SheetType(c) => self.sheet_type(Some(c)),
            Action::SheetErase => self.sheet_type(None),
            Action::SheetReload => self.reload_models(),
            Action::Help => self.show_help(None)?,
            Action::PopupUp => self.app.move_popup(-1),
            Action::PopupDown => self.app.move_popup(1),
            Action::Complete => self.complete(),
            Action::ClosePopup => self.close_popup(),
            Action::PanelUp => self.panel_move(-1),
            Action::PanelDown => self.panel_move(1),
            Action::PanelPick => self.panel_pick()?,
            Action::PanelNumber(n) => self.panel_number(n)?,
            Action::PanelClose => self.panel_close(),
            Action::PanelOpen => self.panel_open(),
            Action::TypeInstead(c) => {
                self.panel_close();
                self.app.view = View::Chat;
                self.app.input.insert(c);
                self.reopen_popup();
            }
            Action::Send => self.submit()?,
            Action::InputUp => self.input_up(),
            Action::InputDown => self.input_down(),
            Action::Search => self.search(),
            Action::SearchType(c) => self.search_type(Some(c)),
            Action::SearchBackspace => self.search_type(None),
            Action::SearchAccept => self.search_accept(),
            Action::SearchCancel => self.search_cancel(),
            Action::ExternalEditor => self.external_editor(),
            Action::Redraw => self.redraw = true,
            Action::Suspend => self.request_suspend(),
            Action::Stash => self.stash_draft(),
            Action::EscapeEmpty => self.escape_empty(esc_armed)?,
            Action::MentionUp => self.move_mention(-1),
            Action::MentionDown => self.move_mention(1),
            Action::MentionPick => self.pick_mention(),
            Action::MentionClose => self.close_mention(),
            Action::SecretType(c) => self.secret_type(Some(c)),
            Action::SecretBackspace => self.secret_type(None),
            Action::SecretSubmit => self.secret_submit()?,
            Action::SecretCancel => self.secret_cancel(),
            Action::Insert(c) => {
                self.app.input.insert(c);
                self.reopen_popup();
            }
            Action::Newline => self.app.input.insert('\n'),
            Action::Backspace => {
                self.app.input.backspace();
                self.reopen_popup();
                if self.app.input.text().is_empty() {
                    self.drop_line();
                }
            }
            Action::Delete => self.app.input.delete(),
            Action::Left => self.app.input.left(),
            Action::Right => self.app.input.right(),
            Action::Home => self.app.input.home(),
            Action::End => self.app.input.end(),
        }
        Ok(())
    }

    /// Ctrl+C while idle: the first asks, the second quits.
    fn quit_ask(&mut self) {
        if std::mem::replace(&mut self.app.quit_armed, true) {
            return self.quit();
        }
        self.app.flash = Some(if self.app.input.text().trim().is_empty() {
            "Press Ctrl+C again to quit".to_string()
        } else {
            "Your message is not sent. Press Ctrl+C again to quit and lose it".to_string()
        });
    }

    fn quit(&mut self) {
        let again = self.quit.asked();
        self.quit = self.quit.again(std::time::Instant::now());
        if again {
            return;
        }
        // A lead's children run in this process: they stop and save before it ends.
        self.threads.stop_all();
        self.cancel_run(CancelCause::Quit);
        if self.ended().is_none() {
            self.app.transcript.notice(
                "Connor quits when its runs stopped. Ctrl+Q again does not wait for them"
                    .to_string(),
            );
        }
    }

    fn cancel_run(&mut self, cause: CancelCause) {
        if let Some(open) = &mut self.open
            && open.run.cancel(cause)
        {
            // A waiting CLI request is denied, so its agent can end the turn.
            if self.live_ask.take().is_some() {
                self.app.request = None;
            }
            self.cancel.cancel();
            self.sync_run_flags();
        }
    }

    /// The footer and keys read these; [`RunState`] is the source.
    fn sync_run_flags(&mut self) {
        let run = self.open.as_ref().map(|o| &o.run);
        self.app.status.running = run.is_some_and(RunState::running);
        self.app.status.cancelling = run.is_some_and(RunState::cancelling);
        if !self.app.status.running {
            self.heartbeat = None;
            self.app.status.stalled_secs = None;
            self.app.status.activity = None;
        } else if self.heartbeat.is_none() {
            self.heartbeat = Some(WorkerBeat::new(std::time::Instant::now()));
        }
    }

    /// Enter: runs the menu's command, a `/command` line, or sends the message; then the
    /// draft a command line took the place of comes back.
    fn submit(&mut self) -> Result<(), String> {
        let result = self.submit_line();
        if self.app.input.text().is_empty()
            && let Some((_, draft)) = self.take_held()
        {
            self.app.input.restore(draft);
        }
        result
    }

    /// A command error goes to the bottom line and keeps the input.
    fn submit_line(&mut self) -> Result<(), String> {
        if let Some(pick) = self.app.popup_selection() {
            if pick.needs_args {
                self.ask_for(&pick.line);
                return Ok(());
            }
            self.app.input.restore(format!("/{}", pick.line));
        }
        if let Some(line) = ShellHelpers::parse(self.app.input.text()) {
            return self.submit_shell(line);
        }
        if let Some(custom) = self.custom_line() {
            return self.submit_custom(custom);
        }
        match CommandHelpers::parse(self.app.input.text(), Surface::Tui) {
            Ok(CommandLine::Message(text)) => {
                let typed = self.app.input.take();
                let sent = self.send(text);
                if sent.is_ok() {
                    self.remember(&typed);
                } else {
                    // Nothing was sent or queued: the message is not lost.
                    self.app.input.restore(typed);
                }
                sent
            }
            Ok(CommandLine::Command(cmd)) => {
                let typed = self.app.input.take();
                self.remember(&typed);
                self.app.popup = Popup::default();
                if let Err(reason) = self.run_command(&cmd) {
                    self.app.input.restore(typed);
                    self.app.flash = Some(reason);
                }
                Ok(())
            }
            Err(err) => {
                self.app.flash = Some(err.to_string());
                Ok(())
            }
        }
    }

    /// Tab in the popup: `/name ` (with a space when it takes arguments).
    fn complete(&mut self) {
        if let Some(pick) = self.app.popup_selection() {
            let space = if pick.takes_args { " " } else { "" };
            self.app.input.restore(format!("/{}{space}", pick.line));
            self.app.popup = Popup::default();
        }
    }

    /// Typing reopens the popup; while the input is a `/name`, the custom commands of
    /// the scope are read again so a new or edited file shows at once.
    fn reopen_popup(&mut self) {
        self.app.popup = Popup::default();
        let text = self.app.input.text();
        if text.starts_with('/') && !text.starts_with("//") && !text.contains(char::is_whitespace) {
            self.reload_custom();
        }
    }

    /// Sends `text`; during a run it goes to the queue, where the run takes it after its
    /// step (the caller records history).
    fn send(&mut self, text: String) -> Result<(), String> {
        if text.trim().is_empty() {
            return Ok(());
        }
        if self.app.telling() {
            return self.tell(&text);
        }
        if self.app.status.running || self.app.request.is_some() {
            return self.queue_message(&text).map(|_| ());
        }
        self.not_quitting()?;
        if self.open.is_none() && self.starting.is_none() {
            self.new_thread(None)?;
        }
        if let Some(starting) = &mut self.starting {
            if starting.first_message.is_some() {
                return Err("The first message is waiting for setup.".into());
            }
            if let Some(start) = &mut self.app.startup {
                start.queued = true;
            }
            self.app.transcript.push(Entry::User(text.clone()));
            starting.first_message = Some(text);
            return Ok(());
        }
        if let Some(open) = &self.open
            && !Self::is_cli(&open.header)
            && let Err(reason) = &open.client
        {
            return Err(format!("cannot call the model: {reason}"));
        }
        let text = self.attach_mentions(text)?;
        self.app.transcript.push(Entry::User(text.clone()));
        self.app.status.title = self.title();
        self.start(Job::Send(text))
    }

    fn decide(&mut self, decision: Decision) -> Result<(), String> {
        if self.open.is_none() {
            return Ok(());
        }
        let request = self.app.request.take();
        if let Some(reply) = self.live_ask.take() {
            // The CLI agent goes on inside the run that asked.
            self.app.transcript.decided(decision);
            let _ = reply.send(decision);
            self.refresh_threads();
            return Ok(());
        }
        let started = self.start(Job::Resume(decision));
        match started {
            Ok(()) => {
                self.app.transcript.decided(decision);
                self.refresh_threads();
            }
            // Nothing was answered, so the request stays on the screen.
            Err(_) => self.app.request = request,
        }
        started
    }

    /// Moves the open thread into a background run. A queued message or a wake can start
    /// it while the user reads a window, so what is open stays open.
    fn start(&mut self, job: Job) -> Result<(), String> {
        if self.app.request.is_some() {
            return Err("answer the waiting request first (Esc shows it)".to_string());
        }
        self.not_quitting()?;
        self.not_starting()?;
        let open = self.open.as_ref().ok_or("no thread is open")?;
        if Self::is_cli(&open.header) {
            return self.start_cli(job);
        }
        let open = self.open.as_mut().ok_or("no thread is open")?;
        let client = open.client.clone()?;
        // `/worktree remove` may have deleted the folder; this restores it from the branch.
        open.thread_root = WorktreeHelpers::thread_root(&self.root, open.header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let mut thread = open.run.begin().ok_or("a run is in progress")?;
        if matches!(job, Job::Send(_)) {
            ProposalHelpers::take_user_note(&mut thread);
        }
        self.cancel.reset();
        let saved = open.saved;
        let thread_root = open.thread_root.clone();
        let model = open.header.model.clone();
        let header = open.header.clone();
        self.sync_run_flags();
        let compact_at = self.effective_compact_at();
        self.bridge.set_compact_at(compact_at);
        self.threads.set_compact_at(compact_at);
        self.bridge.start(RunInput {
            client,
            thread,
            saved,
            thread_root,
            model,
            header,
            job,
        });
        Ok(())
    }

    /// `true` for a thread on a CLI instance (`provider` = `cli:<instance>`).
    fn is_cli(header: &ThreadHeader) -> bool {
        CliStates::instance_of(&header.provider).is_some()
    }

    /// A message to a CLI thread runs through its agent CLI; other jobs do not apply.
    fn start_cli(&mut self, job: Job) -> Result<(), String> {
        let Job::Send(text) = job else {
            return Err(
                "a CLI instance thread takes messages only: `!cmd`, `/compact` and saved approvals do not apply"
                    .to_string(),
            );
        };
        let open = self.open.as_mut().ok_or("no thread is open")?;
        open.thread_root = WorktreeHelpers::thread_root(&self.root, open.header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let mut thread = open.run.begin().ok_or("a run is in progress")?;
        ProposalHelpers::take_user_note(&mut thread);
        self.cancel.reset();
        let run = CliRunInput {
            thread,
            saved: open.saved,
            thread_root: open.thread_root.clone(),
            header: open.header.clone(),
            text,
            cancel: self.cancel.clone(),
        };
        self.sync_run_flags();
        let compact_at = self.effective_compact_at();
        self.bridge.set_compact_at(compact_at);
        self.threads.set_compact_at(compact_at);
        let ready = self.open.as_mut().and_then(|open| open.ready.take());
        if let Some(start) = &mut self.app.startup {
            start.queued = true;
        }
        self.bridge.start_cli(run, ready);
        Ok(())
    }

    /// The run's task panicked and took the thread with it: the thread comes back as it
    /// was last saved, like after a restart.
    fn crashed(&mut self, reason: &str) {
        let reason = format!("the run stopped because of a fault in Connor: {reason}");
        let Some(id) = self.open.as_ref().map(|o| o.header.id.clone()) else {
            return;
        };
        match self.store.load(&id) {
            Ok((_, mut thread, saved)) => {
                thread.cancel = Some(self.cancel.clone());
                self.finish(Finished {
                    thread,
                    saved,
                    result: Err(reason),
                });
            }
            Err(err) => {
                self.live_ask = None;
                self.after_run = None;
                self.close_thread();
                self.sync_run_flags();
                let notice = format!("error: {reason}. The thread cannot be read again: {err}");
                self.app.transcript.notice(notice);
            }
        }
    }

    fn finish(&mut self, finished: Finished) {
        self.live_ask = None;
        let Finished {
            mut thread,
            mut saved,
            result,
        } = finished;
        let cancelled = self.open.as_ref().is_some_and(|o| o.run.cancelling());
        let outcome = Self::outcome(&result, cancelled);
        // The run ended on the screen, so the user sees it.
        self.store.mark_seen(&thread.id);
        let stop = match &result {
            Err(reason) => Some(format!("error: {reason}")),
            Ok(RunEnd::Blocked(reason)) => Some(format!("stopped: {reason}")),
            // The run wrote its own "cancelled by the user" notice.
            Ok(_) => None,
        };
        if let Some(text) = stop {
            let event = AgentEvent::Notice { text };
            self.app.transcript.apply(&event);
            // Kept in the log, so the reopened thread says it too.
            thread.note(&event);
            match self.store.save(&mut thread, saved) {
                Ok(next) => saved = next,
                Err(err) => self.app.transcript.notice(err.to_string()),
            }
        }
        // The thread's own counts (compaction and pruning change the context size).
        self.app.transcript.tokens = TokenUse::of(&thread);
        let pending = thread.pending.as_ref().map(|p| p.approval().clone());
        if let Some(open) = &mut self.open {
            open.run = RunState::idle(thread);
            open.saved = saved;
        }
        self.sync_run_flags();
        self.app.status.scope = self.scope();
        self.set_request(pending);
        self.refresh_threads();
        self.reread_changes();
        self.notify_user(&result);
        self.after_history_job(outcome);
        self.after_run(outcome);
        if std::mem::take(&mut self.new_plan) && outcome == RunOutcome::Ended {
            self.offer_plan();
        }
    }

    /// The terminal gained or lost focus.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// A terminal notification when the open thread's run needs the user or finished,
    /// unless the user looks at it (the terminal has focus).
    fn notify_user(&self, result: &Result<RunEnd, String>) {
        if self.focused {
            return;
        }
        let paused = matches!(result, Ok(RunEnd::Paused(_)));
        if paused || matches!(result, Ok(RunEnd::Done(_))) {
            let goal = self.open.as_ref().map_or("", |o| o.header.goal.as_str());
            TerminalNotify::run_ended(goal, paused);
        }
    }

    /// How the run ended, for the queue: only a pause for an approval and a cancel of the
    /// user keep the queue.
    fn outcome(result: &Result<RunEnd, String>, cancelled: bool) -> RunOutcome {
        match result {
            Ok(RunEnd::Paused(_)) => RunOutcome::Paused,
            Ok(RunEnd::Cancelled) => RunOutcome::Stopped,
            _ if cancelled => RunOutcome::Stopped,
            Ok(RunEnd::Done(_) | RunEnd::StepLimit) => RunOutcome::Ended,
            _ => RunOutcome::Failed,
        }
    }

    /// Start the default CLI thread while the user types.
    pub(super) fn prepare_cli(&mut self) {
        if matches!(
            self.defaults.instance,
            Some(connor_backend::llm::DefaultProvider::Cli(_))
        ) && let Err(err) = self.new_thread(None)
        {
            self.app.transcript.notice(err);
        }
    }

    /// A new thread in the default scope; `goal` replaces the default goal.
    fn new_thread(&mut self, goal: Option<&str>) -> Result<(), String> {
        self.new_thread_with(goal, None)
    }

    /// `/issue <ref>`: a new thread from a GitHub issue or pull request (read with `gh`).
    fn new_thread_from_issue(&mut self, reference: &str) -> Result<(), String> {
        self.not_running("start a new thread")?;
        let gh = Gh::detect().map_err(|err| err.to_string())?;
        let item =
            ForgeStart::resolve(&gh, &self.root, reference).map_err(|err| err.to_string())?;
        self.new_thread_with(Some(&ForgeStart::goal(&item)), Some(&item))?;
        self.app.transcript.notice(format!(
            "Started from {}. Its text is attached to your next message.",
            item.link.url
        ));
        Ok(())
    }

    fn new_thread_with(
        &mut self,
        goal: Option<&str>,
        item: Option<&ForgeItem>,
    ) -> Result<(), String> {
        self.not_running("start a new thread")?;
        let (model, fallback) = self.new_thread_model()?;
        self.new_thread_on(goal, item, model, fallback.as_ref())
    }

    /// The (provider, model, effort) of a new thread, and why it is not the default one.
    fn new_thread_model(&self) -> Result<(NewThreadModel, Option<FallbackChoice>), String> {
        let settings = &self.defaults.settings;
        let effort = (settings.provider.supports_effort()
            && settings.effort != self.models.default_effort())
        .then(|| settings.effort.clone());
        match self.defaults.instance.clone() {
            Some(connor_backend::llm::DefaultProvider::Cli(id)) => {
                let (provider, driver) = Self::cli_thread_model(&id)?;
                let model = self.tool_model.clone().unwrap_or(driver);
                let effort = self.tool_effort.clone();
                return Ok(((provider, model, effort), None));
            }
            Some(connor_backend::llm::DefaultProvider::Api(account)) => {
                self.models
                    .require_account_key(&account)
                    .map_err(|err| format!("{err}; set it or start with another --provider"))?;
                let model = (
                    account.label(),
                    self.defaults.settings.model.clone(),
                    effort,
                );
                return Ok((model, None));
            }
            None => {}
        }
        self.models
            .require_key(self.defaults.settings.provider)
            .map_err(|err| format!("{err}; set it or start with another --provider"))?;
        let provider = self.defaults.settings.provider.as_str();
        let has_key = |p| self.models.has_key(p);
        let fallback = ModelFallback::new_thread(&self.root, provider, &has_key);
        let model = match &fallback {
            Some(f) => (f.provider.clone(), f.model.clone(), None),
            None => (
                provider.to_string(),
                self.defaults.settings.model.clone(),
                effort,
            ),
        };
        Ok((model, fallback))
    }

    /// A new thread in the default scope on `(provider, model, effort)`, started from
    /// `item` when given.
    pub(super) fn new_thread_on(
        &mut self,
        goal: Option<&str>,
        item: Option<&ForgeItem>,
        (provider, model, effort): (String, String, Option<String>),
        fallback: Option<&FallbackChoice>,
    ) -> Result<(), String> {
        if self.starting.is_some() {
            return Err("a new thread is still starting; wait for it to open".to_string());
        }
        // Every root thread is a lead (#657): it may start child threads on components.
        let orchestrate = true;
        let goal = goal.unwrap_or(&self.defaults.goal).to_string();
        let id = Self::new_id();
        let defer = item.is_none() && self.defaults.worktree;
        let worktree = match item {
            _ if !self.defaults.worktree => None,
            Some(item) => {
                ForgeStart::worktree(&self.root, &id, item).map_err(|err| err.to_string())?
            }
            None if defer => None,
            None => WorktreeHelpers::create(NewWorktree {
                root: &self.root,
                thread_id: &id,
                from: None,
            })
            .map_err(|err| err.to_string())?,
        };
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: goal.clone(),
            provider,
            model,
            effort,
            created_ms: Self::now_ms(),
            origin: connor_backend::agent::ThreadOrigin::Root,
            worktree,
            archived: false,
            orchestrate,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let mut thread = AgentThread::new(id, self.defaults.scope.clone(), goal);
        // Plan mode chosen on the start screen counts for the thread started there; that of
        // another open thread does not.
        thread.plan = self.open.is_none() && self.app.status.plan;
        thread.prompt_parts = std::mem::take(&mut self.draft_parts);
        if let Some(item) = item {
            thread.add_context(&ForgeStart::first_message(item));
        }
        if let Some(fallback) = fallback {
            fallback.note(&mut thread);
        }
        if defer {
            return self.start_on_worker(header, thread);
        }
        self.store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        // `create` wrote the notices.
        thread.notices_saved = thread.notices.len();
        if let Some(item) = item {
            ForgeStart::save(&self.root, &header.id, item).map_err(|err| err.to_string())?;
        }
        let lock = self.lock_thread(&header.id)?;
        self.show(ShowThread {
            lock,
            header,
            thread,
            saved: 0,
        })
    }

    /// Creates the new thread's worktree and record on a worker: the TUI stays responsive
    /// and shows progress until the thread opens.
    fn start_on_worker(
        &mut self,
        header: ThreadHeader,
        mut thread: AgentThread,
    ) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let root = self.root.clone();
        let label = header.provider.clone();
        self.bridge.handle().spawn(async move {
            let done = tokio::task::spawn_blocking(move || -> Result<ShowThread, String> {
                let worktree = WorktreeHelpers::create(NewWorktree {
                    root: &root,
                    thread_id: &header.id,
                    from: None,
                })
                .map_err(|err| err.to_string())?;
                let header = ThreadHeader { worktree, ..header };
                let store = ThreadStore::new(&root);
                store
                    .create(&header, &thread)
                    .map_err(|err| err.to_string())?;
                thread.notices_saved = thread.notices.len();
                let lock = store.lock(&header.id).map_err(|err| err.to_string())?;
                Ok(ShowThread {
                    lock,
                    header,
                    thread,
                    saved: 0,
                })
            });
            let result = match done.await {
                Ok(result) => result,
                Err(err) => Err(err.to_string()),
            };
            let _ = tx.send(result);
        });
        self.app.startup = Some(Startup {
            since: std::time::Instant::now(),
            provider: label,
            connected: None,
            queued: false,
        });
        self.starting = Some(Starting {
            first_message: None,
            rx,
            notes_from: self.app.transcript.entries.len(),
            effort: None,
            fleet: None,
        });
        Ok(())
    }

    /// A new thread from the open thread's last finished reply, on a branch from its tip.
    fn fork(&mut self) -> Result<(), String> {
        self.fork_at(None)
    }

    /// A new thread with the open thread's messages up to `keep` (a fork point; `None` =
    /// the last finished reply), branched like [`Self::fork`]. Opens it.
    fn fork_at(&mut self, keep: Option<usize>) -> Result<(), String> {
        self.not_running("fork")?;
        let open = self.open.as_ref().ok_or("open a thread to fork it")?;
        let source = open.run.thread().ok_or("a run is in progress")?;
        let id = Self::new_id();
        let thread = ForkHelpers::fork(ForkInput {
            source,
            new_id: id.clone(),
            keep,
            scope: None,
            goal: None,
        })?;
        let source_header = open.header.clone();
        let worktree = self.follow_worktree(&id, source_header.worktree.as_ref())?;
        let from = source_header.id.clone();
        let header = ThreadHeader {
            id,
            goal: thread.goal.clone(),
            created_ms: Self::now_ms(),
            origin: connor_backend::agent::ThreadOrigin::Forked {
                parent: from.clone(),
            },
            worktree,
            ..source_header
        };
        self.store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        // `create` wrote the copied messages (a fork always ends with a finished reply).
        let saved = thread.messages.len();
        let lock = self.lock_thread(&header.id)?;
        self.show(ShowThread {
            lock,
            header,
            thread,
            saved,
        })?;
        let at = if keep.is_some() {
            "at the picked reply; that thread is unchanged"
        } else {
            "after its last finished reply"
        };
        self.app
            .transcript
            .notice(format!("forked from {from} {at}"));
        Ok(())
    }

    /// Branches the fork's worktree from the source branch tip; uncommitted changes in
    /// the source stay there.
    fn follow_worktree(
        &mut self,
        id: &str,
        source: Option<&ThreadWorktree>,
    ) -> Result<Option<ThreadWorktree>, String> {
        let Some(source) = source else {
            return Ok(None);
        };
        if WorktreeHelpers::is_dirty(&self.root, source).unwrap_or(false) {
            self.app.transcript.notice(format!(
                "uncommitted changes in {} are not carried over; commit them first to keep them",
                source.path
            ));
        }
        WorktreeHelpers::create(NewWorktree {
            root: &self.root,
            thread_id: id,
            from: Some(&source.branch),
        })
        .map_err(|err| err.to_string())
    }

    /// Makes `thread` the open thread and shows it.
    fn show(&mut self, input: ShowThread) -> Result<(), String> {
        let ShowThread {
            lock,
            header,
            mut thread,
            saved,
        } = input;
        let thread_root = WorktreeHelpers::thread_root(&self.root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        thread.cancel = Some(self.cancel.clone());
        let client = self.client_for(&header);
        let mut transcript = Transcript::from_thread(&thread);
        transcript.provider = ApiAccount::parse(&header.provider).map(|a| a.provider);
        if let Err(reason) = &client {
            transcript.notice(format!("cannot call the model: {reason}"));
        }
        if let Some(wait) = AgentRunner::parked_wait_of(&thread) {
            transcript.notice(format!(
                "Interrupted wait: this lead stopped inside `wait_threads` on {} thread(s). To go on waiting, press Tab for Fleet, then / on it. A new message drops the wait.",
                wait.ids.len()
            ));
        }
        transcript.steps = self.app.transcript.steps;
        self.app.transcript = transcript;
        let pending = thread.pending.as_ref().map(|p| p.approval().clone());
        self.app.choice = None;
        self.app.todos.clone_from(&thread.todos);
        self.app.overlay = None;
        self.app.sheet = None;
        self.app.view = View::Chat;
        self.recall = None;
        if self.open.as_ref().is_some_and(|o| o.header.id != header.id) {
            self.end_session();
        }
        let ready =
            (Self::is_cli(&header) && thread.messages.is_empty() && saved == 0).then(|| {
                self.bridge.prepare_cli(CliRunInput {
                    thread: thread.clone(),
                    saved,
                    thread_root: thread_root.clone(),
                    header: header.clone(),
                    text: String::new(),
                    cancel: self.cancel.clone(),
                })
            });
        let previous = self.app.startup.take();
        self.app.startup = ready.as_ref().map(|cli| Startup {
            since: previous
                .filter(|s| s.connected.is_none())
                .map_or_else(std::time::Instant::now, |s| s.since),
            provider: header.provider.trim_start_matches("cli:").to_owned(),
            connected: Some(cli.connected.clone()),
            queued: false,
        });
        self.open = Some(OpenThread {
            ready,
            lock,
            header,
            run: RunState::idle(thread),
            saved,
            thread_root,
            client,
        });
        self.set_request(pending);
        // A kept queue never starts by itself on open (also after a restart): the user acts.
        self.reload_queue();
        self.new_plan = false;
        self.show_saved_plan();
        if !self.app.queue.is_empty() {
            self.app.transcript.notice(format!(
                "{} queued message(s) wait: /queue send starts the first, a new message runs first and the queue follows it, /queue drop <n> drops one",
                self.app.queue.len()
            ));
        }
        self.app.status = self.status();
        self.refresh_threads();
        self.app.changes = Self::no_changes("Reading the changes…");
        self.reread_changes();
        Ok(())
    }

    /// The open thread is left: its `session_end` hooks run in the background.
    fn end_session(&self) {
        if let Some(open) = &self.open {
            HookHelpers::end_session(self.bridge.handle(), &open.header.id, "closed");
        }
    }

    /// The client for the thread's provider at its effort. A CLI thread gets its
    /// instance's read-only one-shot client (`/review`, `/init`, `/bisect`); its messages
    /// run through the agent CLI instead.
    fn client_for(&self, header: &ThreadHeader) -> Result<Arc<ModelClient>, String> {
        self.client_on(&header.provider, header.effort.as_deref())
    }

    fn client_on(&self, provider: &str, effort: Option<&str>) -> Result<Arc<ModelClient>, String> {
        if let Some(instance) = CliStates::instance_of(provider) {
            return CliOneShot::for_instance(instance, &SystemHost).map(CliOneShot::client);
        }
        let account =
            ApiAccount::parse(provider).ok_or_else(|| format!("unknown provider `{provider}`"))?;
        self.models
            .account_client(&account, effort)
            .map_err(|err| err.to_string())
    }

    /// A fixed client serves every provider and effort.
    fn pool(clients: ClientSource) -> ModelPool {
        match clients {
            ClientSource::Provider { effort } => ModelPool::from_env(&effort),
            ClientSource::Fixed(client) => {
                let pool = ModelPool::offline();
                for provider in Provider::ALL {
                    pool.insert(provider, client.clone());
                }
                pool
            }
        }
    }

    /// While a new thread is set up, `open` is still the thread before it: a run started
    /// now would be of that one and end in the new one.
    fn not_starting(&self) -> Result<(), String> {
        if self.starting.is_some() {
            return Err("the new thread is being set up; try again when it is open".to_string());
        }
        Ok(())
    }

    fn not_running(&self, what: &str) -> Result<(), String> {
        if self.app.only_background() {
            return Err(format!(
                "cannot {what} while the background work goes on; wait, or press Esc to stop it"
            ));
        }
        if self.app.status.running {
            return Err(format!(
                "cannot {what} during a run; wait, or press Esc to cancel it"
            ));
        }
        Ok(())
    }

    /// A terminal notification for each thread other than the open one that became
    /// blocked, done or failed since the last read. The first read only records.
    fn notify_background(&mut self, threads: &[ThreadSummary], open: Option<&str>) {
        let now: HashMap<String, ThreadRunStatus> = threads
            .iter()
            .map(|t| (t.header.id.clone(), t.status))
            .collect();
        if let Some(before) = self.statuses.replace(now) {
            for (label, status) in Self::changed_elsewhere(&before, threads, open) {
                TerminalNotify::thread_changed(&label, status);
            }
        }
    }

    /// Threads not `open` whose state differs from `before`, as (label, new state).
    fn changed_elsewhere(
        before: &HashMap<String, ThreadRunStatus>,
        threads: &[ThreadSummary],
        open: Option<&str>,
    ) -> Vec<(String, ThreadRunStatus)> {
        threads
            .iter()
            .filter(|t| Some(t.header.id.as_str()) != open && !t.header.archived)
            .filter(|t| {
                before
                    .get(&t.header.id)
                    .copied()
                    .unwrap_or(ThreadRunStatus::Idle)
                    != t.status
            })
            .map(|t| (t.label().unwrap_or("").to_string(), t.status))
            .collect()
    }

    /// The open thread's row says `working` (and stalled) while its run goes on here, and
    /// so do the rows of a lead's children that run here.
    fn mark_running(&self, threads: &mut [ThreadSummary]) {
        self.threads.mark(threads);
        let current = self.open.as_ref().map(|o| o.header.id.as_str());
        if self.app.status.running
            && let Some(row) = threads
                .iter_mut()
                .find(|t| Some(t.header.id.as_str()) == current)
        {
            if self.live_ask.is_some() {
                row.status = ThreadRunStatus::Blocked;
                row.stalled_secs = None;
            } else {
                row.status = ThreadRunStatus::Working;
                row.stalled_secs = self.app.status.stalled_secs;
            }
            // A live `wait_threads` saves its wait too; it is not interrupted.
            row.interrupted_wait = false;
        }
    }

    fn scope(&self) -> String {
        self.open
            .as_ref()
            .and_then(|o| o.run.thread())
            .map_or_else(|| self.app.status.scope.clone(), |t| t.scope.clone())
    }

    fn new_id() -> String {
        connor_backend::scope::NewId::next()
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }
}

#[cfg(test)]
mod notify_tests {
    use connor_backend::agent::{ThreadHeader, ThreadOrigin};

    use super::*;

    fn row(id: &str, status: ThreadRunStatus) -> ThreadSummary {
        ThreadSummary {
            header: ThreadHeader {
                id: id.into(),
                goal: format!("goal {id}"),
                title: None,
                provider: "anthropic".into(),
                model: "m".into(),
                effort: None,
                created_ms: 1,
                origin: ThreadOrigin::Root,
                worktree: None,
                archived: false,
                orchestrate: false,
                wake_on_child_done: false,
                prompted_by_call: None,
            },
            preview: None,
            last_reply: None,
            last_ms: 1,
            scope: None,
            status,
            usage: Default::default(),
            cost: Default::default(),
            speed: Default::default(),
            ended: None,
            rate_limit: None,
            stalled_secs: None,
            interrupted_wait: false,
        }
    }

    #[test]
    fn background_changes_skip_the_open_thread() {
        use ThreadRunStatus as S;
        let before = HashMap::from([
            ("open".to_string(), S::Working),
            ("bg".to_string(), S::Working),
            ("same".to_string(), S::Done),
        ]);
        let now = [
            row("open", S::Done),
            row("bg", S::Blocked),
            row("same", S::Done),
        ];
        let changed = Controller::changed_elsewhere(&before, &now, Some("open"));
        assert_eq!(changed, [("goal bg".to_string(), S::Blocked)]);
    }
}
