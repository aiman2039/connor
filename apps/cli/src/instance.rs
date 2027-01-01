//! Provider instances from the terminal: `connor providers` lists them with their status,
//! and `connor chat --instance <id>` runs a turn of a CLI instance's agent CLI in a saved
//! thread (`connor chat --resume <thread>` continues it). An API instance runs in
//! `connor chat`'s own loop.

use std::path::Path;
use std::process::ExitCode;

use connor_backend::acp::client::{CliAsk, CliEvent, CliThreadTurn};
use connor_backend::agent::{
    AgentThread, CLI_PROVIDER_PREFIX, CliStates, Decision, NewWorktree, ThreadHeader, ThreadLock,
    ThreadOrigin, ThreadStore, WorktreeHelpers,
};
use connor_backend::llm::{ModelPool, ModelSettings, ProviderInstances, SystemHost, Usage};
use tokio::sync::mpsc;

use crate::chat::{Input, LiveLine, Out, Render};

/// What `connor chat` passes for a CLI thread.
pub(crate) struct InstanceChat<'a> {
    pub(crate) root: &'a Path,
    pub(crate) scope: &'a str,
    pub(crate) goal: &'a str,
    /// A new thread on this instance.
    pub(crate) instance: Option<&'a str>,
    /// The model of a new thread; `None`: the tool chooses.
    pub(crate) model: Option<String>,
    /// Or the CLI thread to continue.
    pub(crate) resume: Option<&'a str>,
    /// Or the thread to fork and continue on the copy.
    pub(crate) fork: Option<&'a str>,
    pub(crate) no_worktree: bool,
    pub(crate) message: &'a str,
}

pub(crate) struct InstanceCommand;

impl InstanceCommand {
    /// `connor providers`: the API providers, then each configured instance.
    pub(crate) fn list() -> Result<ExitCode, String> {
        let pool = ModelPool::from_env(ModelSettings::DEFAULT_EFFORT);
        Out::line("API providers (environment keys; `/login` keys are per session):");
        for state in pool.key_states() {
            Out::line(&format!(
                "  {:<10} {} ({})",
                state.provider.as_str(),
                if state.available {
                    "available"
                } else {
                    "no key"
                },
                state.key_var
            ));
        }
        let file = ProviderInstances::file_path().map_or_else(
            || "(HOME is not set)".to_string(),
            |p| p.display().to_string(),
        );
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let api = pool.instance_keys().map_err(|err| err.to_string())?;
        if !api.is_empty() {
            Out::line(&format!(
                "API instances ({file}; a thread names one `<provider>:<id>`):"
            ));
        }
        for state in api {
            let key = state.key_var.as_deref().unwrap_or("only /login");
            Out::line(&format!(
                "  {} {} · {} ({key})",
                state.label,
                state.display_name,
                if state.available {
                    "available"
                } else {
                    "no key"
                },
            ));
        }
        let statuses = instances.statuses(&SystemHost);
        if statuses.is_empty() {
            Out::line(&format!("CLI instances: none ({file})"));
            return Ok(ExitCode::SUCCESS);
        }
        Out::line(&format!("CLI instances ({file}):"));
        for status in statuses {
            let state = if status.available {
                format!("available · {}", status.adapter.unwrap_or_default())
            } else {
                format!("unavailable · {}", status.reason.unwrap_or_default())
            };
            Out::line(&format!(
                "  {} [{}] {} · {}\n    {state}",
                status.id,
                status.driver.as_str(),
                status.display_name,
                status.config_dir
            ));
        }
        Ok(ExitCode::SUCCESS)
    }

    /// One turn on a CLI instance in a saved Connor thread: a new thread (own worktree by
    /// default) with `instance`, or the CLI thread `resume`, continued in the agent's own
    /// session (`session/load`). Writes outside the scope, commands and fetches ask here;
    /// no answer denies.
    pub(crate) fn chat(input: &InstanceChat<'_>) -> Result<ExitCode, String> {
        let store = ThreadStore::new(input.root);
        let states = CliStates::new(input.root);
        let (_lock, header, mut thread, saved) = Self::open(input, &store, &states)?;
        let thread_root = WorktreeHelpers::thread_root(input.root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        Out::line(&format!(
            "thread {} · scope `{}` · {}",
            header.id, thread.scope, header.provider
        ));
        Out::worktree(header.worktree.as_ref());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        let end = runtime.block_on(async {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let turn = CliThreadTurn {
                workspace_root: input.root,
                thread_root: &thread_root,
                header: &header,
                thread: &mut thread,
                text: input.message,
                cancel: None,
                host: &SystemHost,
                mcp: None,
                background: false,
            }
            .run(tx);
            let show = async {
                let mut usage = Usage::default();
                let mut live = LiveLine::default();
                while let Some(event) = rx.recv().await {
                    match event {
                        CliEvent::Agent(event) => Render::event(&event, &mut usage, &mut live),
                        CliEvent::State(_) => {}
                        CliEvent::Ask { ask, reply } => {
                            let decision = tokio::task::spawn_blocking(move || Self::decide(&ask))
                                .await
                                .unwrap_or(Ok(Decision::Deny))?;
                            let _ = reply.send(decision);
                        }
                    }
                }
                Ok::<(), String>(())
            };
            let (end, shown) = tokio::join!(turn, show);
            shown.map(|()| end)
        })?;
        store
            .save(&mut thread, saved)
            .map_err(|err| err.to_string())?;
        let end = end.map_err(|err| err.to_string())?;
        Out::line(&format!(
            "continue with `connor chat --resume {} \"…\"` (agent session {})",
            header.id, end.session_id
        ));
        if end.cancelled {
            Out::line("(the turn was cancelled)");
        }
        Ok(ExitCode::SUCCESS)
    }

    /// The thread to continue, or a new one on `input.instance`, with its writer lock.
    fn open(
        input: &InstanceChat<'_>,
        store: &ThreadStore,
        states: &CliStates,
    ) -> Result<(ThreadLock, ThreadHeader, AgentThread, usize), String> {
        if let Some(id) = input.fork {
            let (header, thread, saved) =
                crate::chat::ChatCommand::fork_thread(store, input.root, id)?;
            let lock = store.lock(&header.id).map_err(|err| err.to_string())?;
            return Ok((lock, header, thread, saved));
        }
        if let Some(id) = input.resume {
            let lock = store.lock(id).map_err(|err| err.to_string())?;
            let (header, thread, saved) = store.load(id).map_err(|err| err.to_string())?;
            return Ok((lock, header, thread, saved));
        }
        let instance = input
            .instance
            .ok_or("`--instance`, `--resume` or `--fork` is required")?;
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no instance `{instance}`; `connor providers` lists the configured ones")
        })?;
        let scope = connor_backend::scope::ScopeHelpers::normalize_rel_folder(input.scope);
        if !input.root.join(&scope).is_dir() {
            return Err(format!("scope `{scope}` is not a folder in the repo"));
        }
        let id = connor_backend::scope::NewId::next();
        let worktree = if input.no_worktree {
            None
        } else {
            WorktreeHelpers::create(NewWorktree {
                root: input.root,
                thread_id: &id,
                from: None,
            })
            .map_err(|err| err.to_string())?
        };
        let header = ThreadHeader {
            title: None,
            id: id.clone(),
            goal: input.goal.to_string(),
            provider: format!("{CLI_PROVIDER_PREFIX}{instance}"),
            model: input
                .model
                .clone()
                .unwrap_or_else(|| config.config.driver.as_str().to_string()),
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            origin: ThreadOrigin::Root,
            worktree,
            archived: false,
            orchestrate: false,
            wake_on_child_done: false,
            prompted_by_call: None,
        };
        let thread = AgentThread::new(id, scope, input.goal.to_string());
        store
            .create(&header, &thread)
            .map_err(|err| err.to_string())?;
        states
            .create(&header.id, instance)
            .map_err(|err| format!("cannot save the CLI state: {err}"))?;
        let lock = store.lock(&header.id).map_err(|err| err.to_string())?;
        Ok((lock, header, thread, 0))
    }

    /// Asks until the answer is valid. End of input denies.
    fn decide(ask: &CliAsk) -> Result<Decision, String> {
        let what = ask
            .command
            .as_ref()
            .map_or_else(|| ask.title.clone(), |c| format!("run `{c}`"));
        let paths = if ask.paths.is_empty() {
            String::new()
        } else {
            format!(" [{}]", ask.paths.join(", "))
        };
        Out::line(&format!(
            "? permission ({}, {}): {what}{paths}",
            ask.kind, ask.reason
        ));
        loop {
            let Some(answer) = Input::read("  [o]nce / [d]eny > ")? else {
                Out::line("(no input: denied)");
                return Ok(Decision::Deny);
            };
            match answer.trim() {
                "o" | "once" => return Ok(Decision::AllowOnce),
                "d" | "deny" => return Ok(Decision::Deny),
                _ => {}
            }
        }
    }
}
