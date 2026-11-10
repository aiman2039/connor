//! Provider instances from the terminal: `connor providers` lists them with their status,
//! and `connor chat --instance <id>` runs a turn of that instance's agent CLI in a saved
//! thread (`connor chat --resume <thread>` continues it).

use std::path::Path;
use std::process::ExitCode;

use connor_backend::acp::client::{CliAsk, CliError, CliEvent, CliScope, CliTurn, CliTurnEnd};
use connor_backend::agent::{
    AgentEvent, AgentThread, CLI_PROVIDER_PREFIX, CliStates, Decision, NewWorktree, RunEvent,
    ThreadHeader, ThreadLock, ThreadOrigin, ThreadStore, WorktreeHelpers,
};
use connor_backend::llm::{
    ContentBlock, Message, ModelPool, ModelSettings, ProviderInstances, Role, SystemHost, Usage,
};
use tokio::sync::mpsc;

use crate::chat::{Input, Out, Render};

/// What `connor chat` passes for a CLI thread.
pub(crate) struct InstanceChat<'a> {
    pub(crate) root: &'a Path,
    pub(crate) scope: &'a str,
    pub(crate) goal: &'a str,
    /// A new thread on this instance.
    pub(crate) instance: Option<&'a str>,
    /// Or the CLI thread to continue.
    pub(crate) resume: Option<&'a str>,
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
        if instances.list().is_empty() {
            Out::line(&format!("CLI instances: none ({file})"));
            return Ok(ExitCode::SUCCESS);
        }
        Out::line(&format!("CLI instances ({file}):"));
        for status in instances.statuses(&SystemHost) {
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
        let instance = CliStates::instance_of(&header.provider)
            .ok_or_else(|| format!("thread {} does not run on a CLI instance", header.id))?;
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no instance `{instance}`; `connor providers` lists the configured ones")
        })?;
        let launch = config
            .launch(&SystemHost)
            .map_err(|reason| format!("instance `{instance}` is unavailable: {reason}"))?;
        let thread_root = WorktreeHelpers::thread_root(input.root, header.worktree.as_ref())
            .map_err(|err| err.to_string())?;
        let scope = CliScope::new(&thread_root, &thread.scope)
            .map_err(|err| format!("scope `{}` is not a folder: {err}", thread.scope))?;
        let session = states.load(&header.id).and_then(|r| r.session_id);
        Out::line(&format!(
            "thread {} · scope `{}` · {} ({instance})",
            header.id,
            thread.scope,
            config.display_name()
        ));
        Out::worktree(header.worktree.as_ref());
        thread.run.start(false);
        thread
            .run
            .apply(RunEvent::Send)
            .map_err(|err| err.to_string())?;
        thread.messages.push(Message {
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: input.message.to_string(),
            }],
            raw: None,
        });
        let turn = CliTurn {
            launch: &launch,
            scope: &scope,
            resume: session.as_deref(),
            prompt: input.message,
        };
        let end = Self::run(turn, &header.id, &states, &mut thread)?;
        let event = match &end {
            Ok(end) if end.cancelled => RunEvent::Cancel,
            Ok(_) => RunEvent::EndTurn,
            Err(_) => RunEvent::ModelError,
        };
        thread.run.apply(event).map_err(|err| err.to_string())?;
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
        if let Some(id) = input.resume {
            let lock = store.lock(id).map_err(|err| err.to_string())?;
            let (header, thread, saved) = store.load(id).map_err(|err| err.to_string())?;
            return Ok((lock, header, thread, saved));
        }
        let instance = input
            .instance
            .ok_or("`--instance` or `--resume` is required")?;
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no instance `{instance}`; `connor providers` lists the configured ones")
        })?;
        let scope = connor_backend::scope::ScopeHelpers::normalize_rel_folder(input.scope);
        if !input.root.join(&scope).is_dir() {
            return Err(format!("scope `{scope}` is not a folder in the repo"));
        }
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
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
            model: config.config.driver.as_str().to_string(),
            effort: None,
            created_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            origin: ThreadOrigin::Root,
            worktree,
            archived: false,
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

    /// Runs the turn: shows events, asks the user, saves state reports and keeps the
    /// agent's messages in the thread.
    fn run(
        turn: CliTurn<'_>,
        id: &str,
        states: &CliStates,
        thread: &mut AgentThread,
    ) -> Result<Result<CliTurnEnd, CliError>, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        runtime.block_on(async {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let run = turn.run(tx);
            let show = async {
                let mut usage = Usage::default();
                while let Some(event) = rx.recv().await {
                    match event {
                        CliEvent::Agent(event) => {
                            Render::event(&event, &mut usage);
                            if let AgentEvent::Message { text } = event {
                                thread.messages.push(Message {
                                    role: Role::Assistant,
                                    content: vec![ContentBlock::Text { text }],
                                    raw: None,
                                });
                            }
                        }
                        CliEvent::State(report) => {
                            if let Err(err) = states.apply(id, &report) {
                                Out::line(&format!("(cannot save the CLI state: {err})"));
                            }
                        }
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
            let (end, shown) = tokio::join!(run, show);
            shown?;
            Ok(end)
        })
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
