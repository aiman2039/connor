//! `connor tui`: a full-screen terminal UI over the agent loop.
//!
//! - `controller`: applies key actions and run messages to the state and the store.
//! - `bridge`: runs [`AgentRunner`](connor_backend::agent::AgentRunner) on a background task.
//! - `state`, `transcript`, `tree`, `editor`, `history`, `queue`: view state and pure
//!   reducers. `external`: Ctrl+G opens the input in `$VISUAL` / `$EDITOR`.
//! - `keys`: key → action. `render`, `lines`, `help`: drawing. `terminal`: setup and restore.
//! - `external`: text edited in `$VISUAL` / `$EDITOR` while the full screen is left.
//! - `mention`: the `@` file picker. `clipboard`: `/copy` (OSC 52 and native tools).
//! - Slash commands: parsed by `connor_backend::commands`, run in `controller::commands`.

mod bridge;
mod clipboard;
mod controller;
mod diff;
mod editor;
mod external;
mod help;
mod history;
mod keys;
mod lines;
mod mention;
mod queue;
mod render;
mod state;
mod terminal;
mod transcript;
mod tree;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::ValueEnum;
use connor_backend::llm::{
    ContentBlock, Message, ModelClient, ModelResponse, ModelSettings, Provider, Role,
    ScriptedClient, StopReason, Usage,
};
use crossterm::event::{self, Event, KeyEventKind};

use crate::RootHelpers;
use controller::{ClientSource, Controller, ControllerInput, NewThreadDefaults};
use external::ExternalEditor;
use keys::KeyMap;
use render::Render;
use terminal::TerminalGuard;

/// How long the UI waits for a key before it checks for run events again.
const TICK: Duration = Duration::from_millis(50);

#[derive(clap::Args)]
pub struct TuiArgs {
    /// Repo root. Default: git top-level of the current directory.
    #[arg(long)]
    root: Option<PathBuf>,
    /// Scope folder for new threads, repo-relative.
    #[arg(long, default_value = ".")]
    scope: String,
    /// Open this saved thread.
    #[arg(long, value_name = "ID")]
    thread: Option<String>,
    /// One-line goal for new threads; re-sent every turn.
    #[arg(long, default_value = "")]
    goal: String,
    #[arg(long, value_enum, default_value_t = ProviderArg::Anthropic)]
    provider: ProviderArg,
    /// Model id for new threads. Default for Anthropic: `claude-opus-5-5`. Required for
    /// OpenAI and OpenRouter.
    #[arg(long)]
    model: Option<String>,
    /// Anthropic effort: low, medium, high, xhigh, max.
    #[arg(long, default_value = "high")]
    effort: String,
    /// Model calls per message before Connor stops and asks you to continue.
    #[arg(long, default_value_t = 50)]
    max_steps: usize,
    /// Compact older turns into a summary once a model call used more tokens than this
    /// (0 = never).
    #[arg(long, default_value_t = 150_000)]
    compact_at: u64,
    /// Run new threads in the main tree instead of their own git worktree and branch.
    #[arg(long)]
    no_worktree: bool,
    /// Replay model responses from a JSON file instead of calling a provider (tests).
    #[arg(long, hide = true)]
    scripted: Option<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ProviderArg {
    Anthropic,
    Openai,
    Openrouter,
}

/// One scripted model turn: the assistant blocks and the stop reason.
#[derive(serde::Deserialize)]
struct ScriptedTurn {
    content: Vec<ContentBlock>,
    stop: StopReason,
}

pub struct TuiCommand;

impl TuiCommand {
    pub fn execute(args: &TuiArgs) -> Result<ExitCode, String> {
        let root = RootHelpers::resolve(args.root.as_deref())?
            .canonicalize()
            .map_err(|err| format!("cannot resolve root: {err}"))?;
        let defaults = Self::defaults(args, &root)?;
        let clients = Self::clients(args)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        let mut controller = Controller::new(ControllerInput {
            handle: runtime.handle().clone(),
            root,
            defaults,
            clients,
            max_steps: args.max_steps,
            compact_at_tokens: args.compact_at,
        });
        if let Some(id) = &args.thread {
            controller.open_thread(id)?;
        }
        let mut guard = TerminalGuard::enter()?;
        Self::run(&mut guard, &mut controller)?;
        drop(guard);
        Ok(ExitCode::SUCCESS)
    }

    /// Draw, apply run events, read one key; until the user quits and no run is left.
    fn run(guard: &mut TerminalGuard, controller: &mut Controller) -> Result<(), String> {
        let io = |err: std::io::Error| format!("terminal: {err}");
        while !controller.done() {
            guard
                .terminal
                .draw(|frame| Render::draw(frame, &controller.app))
                .map_err(io)?;
            controller.drain();
            if !event::poll(TICK).map_err(io)? {
                continue;
            }
            if let Event::Key(key) = event::read().map_err(io)?
                && key.kind != KeyEventKind::Release
                && let Some(action) = KeyMap::action(controller.app.key_context(), key)
            {
                controller.dispatch(action);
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
                let text = guard.suspended(|| {
                    ExternalEditor::from_env()
                        .edit(&request.text)
                        .and_then(|edited| {
                            edited.ok_or_else(|| "the editor failed; nothing was saved".to_string())
                        })
                })?;
                controller.finish_edit(&request, text);
            }
        }
        Ok(())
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

    fn defaults(args: &TuiArgs, root: &std::path::Path) -> Result<NewThreadDefaults, String> {
        let scope = connor_backend::scope::ScopeHelpers::normalize_rel_folder(&args.scope);
        if !root.join(&scope).is_dir() {
            return Err(format!("scope `{scope}` is not a folder in the repo"));
        }
        let provider = match args.provider {
            ProviderArg::Anthropic => Provider::Anthropic,
            ProviderArg::Openai => Provider::OpenAi,
            ProviderArg::Openrouter => Provider::OpenRouter,
        };
        let settings = ModelSettings::new(provider, args.model.clone(), &args.effort)
            .map_err(|err| format!("{err} (use --model)"))?;
        Ok(NewThreadDefaults {
            scope,
            goal: args.goal.clone(),
            settings,
            worktree: !args.no_worktree,
        })
    }

    fn clients(args: &TuiArgs) -> Result<ClientSource, String> {
        let Some(path) = &args.scripted else {
            return Ok(ClientSource::Provider {
                effort: args.effort.clone(),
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
                usage: Usage::default(),
                notices: Vec::new(),
            })
            .collect();
        ModelClient::Scripted(ScriptedClient::new(responses))
    }
}
