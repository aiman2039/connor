//! Provider instances from the terminal: `connor providers` lists them with their status,
//! and `connor chat --instance <id>` runs one turn of that instance's agent CLI.

use std::path::Path;
use std::process::ExitCode;

use connor_backend::acp::client::{CliAsk, CliEvent, CliScope, CliTurn};
use connor_backend::agent::Decision;
use connor_backend::llm::{ModelPool, ModelSettings, ProviderInstances, SystemHost, Usage};
use tokio::sync::mpsc;

use crate::chat::{Input, Out, Render};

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

    /// One turn on a CLI instance, in the scope folder of the main tree. Writes outside the
    /// scope, commands and fetches ask here; no answer denies.
    pub(crate) fn chat(
        root: &Path,
        scope: &str,
        instance: &str,
        session: Option<&str>,
        message: &str,
    ) -> Result<ExitCode, String> {
        let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
        let config = instances.get(instance).ok_or_else(|| {
            format!("no instance `{instance}`; `connor providers` lists the configured ones")
        })?;
        let launch = config
            .launch(&SystemHost)
            .map_err(|reason| format!("instance `{instance}` is unavailable: {reason}"))?;
        let scope = CliScope::new(root, scope)
            .map_err(|err| format!("scope `{scope}` is not a folder in the repo: {err}"))?;
        Out::line(&format!(
            "instance {instance} · {} · scope `{}` (main tree, no worktree)",
            config.display_name(),
            scope.cwd().display()
        ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        let end = runtime.block_on(async {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let run = CliTurn {
                launch: &launch,
                scope: &scope,
                resume: session,
                prompt: message,
            }
            .run(tx);
            let show = async {
                let mut usage = Usage::default();
                while let Some(event) = rx.recv().await {
                    match event {
                        CliEvent::Agent(event) => Render::event(&event, &mut usage),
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
            end.map_err(|err| err.to_string())
        })?;
        Out::line(&format!(
            "session {} · continue with `connor chat --instance {instance} --session {} \"…\"`",
            end.session_id, end.session_id
        ));
        if end.cancelled {
            Out::line("(the turn was cancelled)");
        }
        Ok(ExitCode::SUCCESS)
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
