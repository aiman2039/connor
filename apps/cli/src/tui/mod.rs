//! `connor tui`: a full-screen terminal UI over the agent loop.
//!
//! - `controller`: applies key actions and run messages to the state and the store.
//! - `bridge`: runs [`AgentRunner`](connor_backend::agent::AgentRunner) on a background task.
//! - `host`: runs a lead thread's children in this process (#657).
//! - `ending`: ends the process on SIGHUP and SIGTERM as a quit does (#905).
//! - `system`: the terminal and other programs. `terminal`: setup and restore. `recovery`:
//!   the in-app editor's unsaved text, kept when the process ends while it is open.
//!   `external`: text edited in `$VISUAL` / `$EDITOR` while the full screen is left.
//!   `clipboard`: `/copy` (OSC 52 and native tools).
//! - `state`, `transcript`, `tree`, `editor`, `history`, `queue`: view state and pure
//!   reducers. Three views share the screen: Chat, Changes (`diff`) and Threads (`tree`).
//! - `panel`: the choice panel (permission requests, questions, confirmations). `sheet`:
//!   lists to pick from (models, permissions, context). `menu`: the `/` menu.
//! - `swarm`: a lead and its workers in the thread list.
//! - `keys`: key → action. `view`, `help`: drawing.
//! - `embedded`: the in-app vim editor of `/context`, `/context summary edit` and `/spec edit`.
//! - `mention`: the `@` file picker.
//! - Slash commands: parsed by `connor_backend::commands`, run in `controller::commands`.

mod bridge;
mod controller;
mod diff;
mod editor;
mod embedded;
mod ending;
mod help;
mod history;
mod host;
mod init_run;
mod keys;
mod mention;
mod menu;
mod panel;
mod queue;
mod sheet;
mod state;
mod swarm;
mod system;
mod trace;
mod transcript;
mod tree;
mod view;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use connor_backend::agent::RunLimits;
use connor_backend::config::LayeredSettings;
use connor_backend::llm::{
    ContentBlock, Message, ModelClient, ModelResponse, Role, ScriptedClient, StopReason, Usage,
};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, MouseEventKind};

use crate::RootHelpers;
use crate::model::{ModelArgs, ModelHelpers};
use controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults, UiEnd};
use ending::{EndFlag, EndHeld, Ending};
use keys::{Action, KeyMap};

use system::external::ExternalEditor;
use system::pace::Pace;
use system::terminal::TerminalGuard;
use view::render::Render;

/// How long the UI waits for a key before it checks for run events again.
const TICK: Duration = Duration::from_millis(50);

#[derive(clap::Args)]
pub struct TuiArgs {
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    pub(crate) root: Option<PathBuf>,
    /// Scope folder for new threads, repo-relative.
    #[arg(long, default_value = ".")]
    scope: String,
    /// Open this saved thread. Connor prints its id when it ends.
    #[arg(long, value_name = "ID", alias = "thread")]
    resume: Option<String>,
    /// One-line goal for new threads; re-sent every turn.
    #[arg(long, default_value = "")]
    goal: String,
    #[command(flatten)]
    llm: ModelArgs,
    /// Model calls per message before Connor stops and asks you to continue (0 = no
    /// limit).
    #[arg(long, default_value_t = connor_backend::agent::RunLimits::DEFAULT_MAX_STEPS)]
    max_steps: usize,
    /// Compact older turns into a summary once a model call used more tokens than this
    /// (0 = never; default: the model's context window, never when it is unknown).
    #[arg(long)]
    compact_at: Option<u64>,
    /// Run new threads in the main tree instead of their own git worktree and branch.
    #[arg(long)]
    no_worktree: bool,
    /// Replay model responses from a JSON file instead of calling a provider (tests).
    #[arg(long, hide = true)]
    scripted: Option<PathBuf>,
}

/// One scripted model turn: the assistant blocks, the stop reason, and the tokens it
/// reports (default 0).
#[derive(serde::Deserialize)]
struct ScriptedTurn {
    content: Vec<ContentBlock>,
    stop: StopReason,
    #[serde(default)]
    usage: Usage,
}

/// The open thread's id, for the line Connor prints when it ends.
#[derive(Clone, Default)]
struct OpenId(Arc<Mutex<Option<String>>>);

impl OpenId {
    fn set(&self, id: Option<&str>) {
        if let Ok(mut open) = self.0.lock()
            && open.as_deref() != id
        {
            *open = id.map(str::to_string);
        }
    }

    fn get(&self) -> Option<String> {
        self.0.lock().ok()?.clone()
    }
}

pub struct TuiCommand;

impl TuiCommand {
    pub fn execute(args: &TuiArgs) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(args.root.as_deref())?;
        crate::trust::TrustGate::ensure(&root)?;
        crate::state::SessionData::prepare(&root);
        let defaults = Self::defaults(args, &root)?;
        let clients = Self::clients(args)?;
        let compact_at = Self::compact_at(args)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        let mut controller = Controller::new(ControllerInput {
            handle: runtime.handle().clone(),
            root: root.clone(),
            defaults,
            clients,
            max_steps: args.max_steps,
            compact_at,
        });
        if let Some(id) = &args.resume {
            controller.open_thread(id)?;
        } else {
            controller.prepare_cli();
        }
        let store = connor_backend::agent::ThreadStore::new(&root);
        let open = OpenId::default();
        let ui_open = open.clone();
        controller.warm_context();
        controller.show_unsaved();
        let held = EndHeld {
            threads: controller.threads(),
            unsaved: controller.unsaved(),
        };
        let ended = Ending::run(runtime, &held, move |end| {
            let mut guard = TerminalGuard::enter()?;
            Self::run(&mut guard, &mut controller, end, &ui_open)
        });
        if let Some(id) = open.get().filter(|id| store.header(id).is_ok()) {
            use std::io::Write as _;
            // The terminal may be gone.
            let _ = writeln!(
                std::io::stderr(),
                "Continue this thread: {}",
                Self::resume_command(&id, args.root.as_deref())
            );
        }
        ended
    }

    /// The command that opens thread `id` again. `root` is the `--root` of this start.
    fn resume_command(id: &str, root: Option<&std::path::Path>) -> String {
        let root = root.map_or_else(String::new, |root| {
            format!(
                " --root '{}'",
                root.display().to_string().replace('\'', r"'\''")
            )
        });
        format!("connor tui{root} --resume {id}")
    }

    /// Draw, apply run events, read one key; until the user quits and no run is left (or
    /// those left do not stop), or `end` is set.
    fn run(
        guard: &mut TerminalGuard,
        controller: &mut Controller,
        end: &EndFlag,
        open: &OpenId,
    ) -> Result<UiEnd, String> {
        let io = |err: std::io::Error| format!("terminal: {err}");
        let mut pace = Pace::default();
        while !end.is_set() {
            open.set(controller.app.status.thread_id.as_deref());
            if let Some(ended) = controller.ended() {
                return Ok(ended);
            }
            if guard.recover()? {
                pace.changed();
            }
            let size = guard.terminal.size().map_err(io)?;
            if controller.app.size != (size.width, size.height) {
                controller.app.size = (size.width, size.height);
                pace.changed();
            }
            if pace.due(std::time::Instant::now(), controller.working()) {
                controller.embedded_resize();
                guard
                    .terminal
                    .draw(|frame| Render::draw(frame, &controller.app))
                    .map_err(io)?;
                controller.app.drawn(std::time::Instant::now());
            }
            if controller.drain() {
                pace.changed();
            }
            if !event::poll(TICK).map_err(io)? {
                continue;
            }
            pace.changed();
            // Typed text that waits is read before the next draw: a terminal that sends a
            // paste as keys would else cost one draw for each character.
            let started = std::time::Instant::now();
            loop {
                let event = event::read().map_err(io)?;
                let more = Self::types(controller, &event) && started.elapsed() < TICK;
                Self::apply(controller, event);
                if !more || !event::poll(Duration::ZERO).map_err(io)? {
                    break;
                }
            }
            if controller.take_redraw() {
                guard.terminal.clear().map_err(io)?;
            }
            if controller.take_suspend() {
                guard.suspended(Self::stop_self)?;
                guard.terminal.clear().map_err(io)?;
            }
            if let Some(text) = controller.take_editor_request() {
                Self::edit_externally(guard, controller, &text)?;
            }
            if let Some(request) = controller.take_edit() {
                controller.open_embedded(request);
            }
        }
        Ok(UiEnd::Idle)
    }

    /// A character for a text, not a choice: what it does needs no look at the screen.
    fn types(controller: &Controller, event: &Event) -> bool {
        let Event::Key(key) = event else {
            return false;
        };
        matches!(key.code, KeyCode::Char(_))
            && !controller.embedded_open()
            && matches!(
                KeyMap::action(controller.app.key_context(), *key),
                Some(Action::Insert(_) | Action::SheetType(_) | Action::SecretType(_))
            )
    }

    fn apply(controller: &mut Controller, event: Event) {
        if matches!(controller.app.focus(), state::Focus::Overlay)
            && let Some(trace) = controller
                .app
                .overlay
                .as_mut()
                .and_then(|o| o.trace.as_mut())
            && trace.handle(&event)
        {
            return;
        }
        if matches!(controller.app.focus(), state::Focus::Overlay)
            && controller.init_run_event(&event)
        {
            return;
        }
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if controller.embedded_open() {
                    controller.embedded_key(key);
                } else if let Some(action) = KeyMap::action(controller.app.key_context(), key) {
                    controller.dispatch(action);
                }
            }
            Event::Paste(text) => controller.paste(&text),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => controller.wheel(-1),
                MouseEventKind::ScrollDown => controller.wheel(1),
                _ => {}
            },
            Event::FocusGained => controller.set_focused(true),
            Event::FocusLost => controller.set_focused(false),
            _ => {}
        }
    }

    /// Ctrl+Z: stops the process group like a shell's Ctrl+Z; `fg` continues it here.
    /// Raw mode turns off the terminal's own Ctrl+Z, so Connor sends the signal itself.
    fn stop_self() {
        use std::io::Write as _;
        let _ = writeln!(
            std::io::stderr(),
            "connor tui is suspended; type `fg` to return"
        );
        let _ = std::process::Command::new("kill")
            .args(["-TSTP", "0"])
            .status();
    }

    /// Ctrl+G: leaves the full screen, runs `$VISUAL` / `$EDITOR` on the input, comes back.
    fn edit_externally(
        guard: &mut TerminalGuard,
        controller: &mut Controller,
        text: &str,
    ) -> Result<(), String> {
        guard.suspend()?;
        let result = ExternalEditor::from_env().edit(text);
        guard.resume()?;
        controller.editor_finished(result);
        Ok(())
    }

    /// The user's context window: `--compact-at`, else the `context.window` setting. `None`
    /// = the model's own window.
    fn compact_at(args: &TuiArgs) -> Result<Option<u64>, String> {
        if let Some(tokens) = args.compact_at {
            return Ok(Some(tokens));
        }
        match LayeredSettings::var("CONNOR_CONTEXT_WINDOW") {
            Some(raw) => RunLimits::parse_context_window(&raw)
                .map(Some)
                .map_err(|err| format!("context.window: {err}")),
            None => Ok(None),
        }
    }

    fn defaults(args: &TuiArgs, root: &std::path::Path) -> Result<NewThreadDefaults, String> {
        let scope = connor_backend::scope::ScopeHelpers::normalize_rel_folder(&args.scope);
        if !root.join(&scope).is_dir() {
            return Err(format!("scope `{scope}` is not a folder in the repo"));
        }
        let (settings, instance) = ModelHelpers::settings_and_default(
            &args.llm,
            &ModelHelpers::env,
            &ModelHelpers::instances,
        )?;
        Ok(NewThreadDefaults {
            scope,
            goal: args.goal.clone(),
            settings,
            instance,
            worktree: !args.no_worktree,
        })
    }

    fn clients(args: &TuiArgs) -> Result<ClientSource, String> {
        let Some(path) = &args.scripted else {
            return Ok(ClientSource::Provider {
                effort: ModelHelpers::effort(&args.llm, &ModelHelpers::env),
            });
        };
        let text = std::fs::read_to_string(path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let turns: Vec<ScriptedTurn> =
            serde_json::from_str(&text).map_err(|err| format!("invalid script: {err}"))?;
        Ok(ClientSource::Fixed(Arc::new(Self::scripted(turns))))
    }

    fn scripted(turns: Vec<ScriptedTurn>) -> ModelClient {
        let responses = turns
            .into_iter()
            .map(|turn| ModelResponse {
                message: Message {
                    role: Role::Assistant,
                    content: turn.content,
                    raw: None,
                },
                stop: turn.stop,
                usage: turn.usage,
                notices: Vec::new(),
            })
            .collect();
        ModelClient::Scripted(ScriptedClient::new(responses))
    }
}
