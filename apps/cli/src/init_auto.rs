//! `connor init --auto`: picks the model as `connor chat` does (`--provider`, `--model`,
//! `--effort`, the `CONNOR_*` settings, or a CLI instance with `--instance`), runs
//! [`AutoInit`] and prints what changed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use connor_backend::acp::client::{CliEvent, CliScope, CliTurn};
use connor_backend::agent::{AgentEvent, Decision};
use connor_backend::check::Diagnostic;
use connor_backend::llm::{
    CliLaunch, JsonAskInput, ModelClient, ModelPool, ProviderInstances, StructuredHelpers,
    SystemHost,
};
use connor_backend::scip::ScipIndex;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::auto::{Ask, AutoInit, AutoInput, AutoOutcome, JsonAsker};
use crate::model::{ModelArgs, ModelHelpers};

/// Tokens one answer may use (a batch of up to six components).
const MAX_TOKENS: u32 = 16_000;

/// What `connor init --auto` reads from its flags.
pub(crate) struct InitAutoArgs<'a> {
    pub(crate) root: &'a Path,
    pub(crate) dry_run: bool,
    pub(crate) component: Option<&'a str>,
    pub(crate) max_rounds: usize,
    pub(crate) instance: Option<&'a str>,
    /// Answers from a script file instead of a model (tests).
    pub(crate) scripted: Option<&'a Path>,
    pub(crate) model: &'a ModelArgs,
}

pub(crate) struct InitAutoCommand;

impl InitAutoCommand {
    /// The model is picked (and its key checked) before anything is written.
    pub(crate) fn execute(args: &InitAutoArgs<'_>) -> Result<ExitCode, String> {
        let asker = Self::asker(args)?;
        let scip = ScipIndex::new();
        let outcome = AutoInit::run(
            &AutoInput {
                root: args.root,
                scip: &scip,
                dry_run: args.dry_run,
                component: args.component,
                max_rounds: args.max_rounds,
            },
            asker.as_ref(),
        )?;
        Self::print(&outcome);
        Ok(if outcome.failed() {
            ExitCode::from(crate::EXIT_FINDINGS)
        } else {
            ExitCode::SUCCESS
        })
    }

    fn asker(args: &InitAutoArgs<'_>) -> Result<Box<dyn JsonAsker>, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        if let Some(id) = args.instance {
            let instances = ProviderInstances::load().map_err(|err| err.to_string())?;
            let instance = instances.get(id).ok_or_else(|| {
                format!("no instance `{id}`; `connor providers` lists the configured ones")
            })?;
            let launch = instance
                .launch(&SystemHost)
                .map_err(|reason| format!("instance `{id}` is unavailable: {reason}"))?;
            return Ok(Box::new(InstanceAsker { launch, runtime }));
        }
        if let Some(path) = args.scripted {
            return Ok(Box::new(ApiAsker {
                client: crate::chat::ChatCommand::scripted_client(path)?,
                model: "scripted".to_string(),
                runtime,
            }));
        }
        let settings = ModelHelpers::settings(args.model, &ModelHelpers::env)?;
        ModelHelpers::require_key(settings.provider)?;
        let client = ModelPool::from_env(&settings.effort)
            .client_with_effort(settings.provider, Some(&settings.effort))
            .map_err(|err| err.to_string())?;
        Ok(Box::new(ApiAsker {
            client,
            model: settings.model,
            runtime,
        }))
    }

    fn print(outcome: &AutoOutcome) {
        let mut out = std::io::stdout();
        let dry = outcome.draft.dry_run();
        let verb = if dry { "would create" } else { "created" };
        for file in &outcome.created {
            let _ = writeln!(out, "{verb} {file}");
        }
        for line in &outcome.fixed {
            let _ = writeln!(out, "fixed{line}");
        }
        let populate = &outcome.populate;
        for folder in &populate.filled {
            let _ = writeln!(out, "filled {folder}");
        }
        for folder in &populate.refreshed {
            let _ = writeln!(out, "refreshed the generated sections of {folder}");
        }
        for skipped in &populate.skipped {
            let _ = writeln!(out, "skipped {skipped}");
        }
        for line in &outcome.rules.kept {
            let _ = writeln!(out, "rule kept {line}");
        }
        for line in &outcome.rules.dropped {
            let _ = writeln!(out, "rule dropped {line}");
        }
        let repair = &outcome.repair;
        for line in &repair.kept {
            let _ = writeln!(out, "repair kept {line}");
        }
        for line in &repair.dropped {
            let _ = writeln!(out, "repair dropped {line}");
        }
        for note in &outcome.notes {
            let _ = writeln!(out, "note: {note}");
        }
        if dry {
            let _ = write!(out, "{}", outcome.draft.diff());
        }
        let changed = outcome.draft.changed();
        let _ = writeln!(
            out,
            "{} component(s) filled in {} ask(s), {} statement(s) proposed, {} rule(s) kept, {} dropped, {} repair round(s); {} file(s) {}",
            populate.filled.len(),
            populate.asks + repair.asks,
            populate.statements,
            outcome.rules.kept.len() + repair.kept.len(),
            outcome.rules.dropped.len() + repair.dropped.len(),
            repair.rounds,
            changed.len(),
            if dry {
                "to change (dry run, nothing written)"
            } else {
                "changed (nothing committed; review with `git diff`)"
            }
        );
        Self::report(&mut out, outcome);
    }

    /// The findings left, in three groups, each with its `--explain` hint.
    fn report(out: &mut impl Write, outcome: &AutoOutcome) {
        let left = &outcome.repair.left;
        let (warnings, errors): (Vec<&Diagnostic>, Vec<&Diagnostic>) =
            outcome.findings.iter().partition(|d| d.code.is_warning());
        let (spec, code): (Vec<&Diagnostic>, Vec<&Diagnostic>) =
            errors.into_iter().partition(|d| left.contains(d));
        let groups = [
            (
                "the code breaks a rule (the run never changes code and never excuses a finding):",
                code,
            ),
            ("spec findings the repair rounds could not fix:", spec),
            ("warnings:", warnings),
        ];
        for (title, list) in groups {
            if list.is_empty() {
                continue;
            }
            let _ = writeln!(out, "{title}");
            for d in list {
                let at = d
                    .line
                    .map_or_else(|| d.file.clone(), |line| format!("{}:{line}", d.file));
                let _ = writeln!(out, "  - {at}: [{}] {}", d.code, d.message);
                let _ = writeln!(out, "    see `connor check --explain {}`", d.code);
            }
        }
    }
}

/// An API provider through the structured JSON ask.
struct ApiAsker {
    client: Arc<ModelClient>,
    model: String,
    runtime: tokio::runtime::Runtime,
}

impl JsonAsker for ApiAsker {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        self.runtime
            .block_on(StructuredHelpers::ask_json(&JsonAskInput {
                client: &self.client,
                model: &self.model,
                system: &ask.system,
                user: &ask.user,
                schema: &ask.schema,
                max_tokens: MAX_TOKENS,
            }))
            .map_err(|err| format!("the model did not answer: {err}"))
    }
}

/// A CLI instance (#513): one turn of its agent in an empty scratch folder, every
/// permission denied, the answer read from its text.
struct InstanceAsker {
    launch: CliLaunch,
    runtime: tokio::runtime::Runtime,
}

impl JsonAsker for InstanceAsker {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        let scratch = Scratch::new()?;
        let scope = CliScope::new(&scratch.0, ".").map_err(|err| err.to_string())?;
        let prompt = format!(
            "{}\n\n{}\n\nDo not use tools and do not change files. Reply with ONLY a JSON object that matches this JSON Schema. No prose, no code fences.\n{}",
            ask.system, ask.user, ask.schema
        );
        let said = self.runtime.block_on(async {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let turn = CliTurn {
                launch: &self.launch,
                scope: &scope,
                resume: None,
                prompt: &prompt,
                cancel: None,
            }
            .run(tx);
            let collect = async {
                let mut said = Vec::new();
                while let Some(event) = rx.recv().await {
                    match event {
                        CliEvent::Agent(AgentEvent::Message { text }) => said.push(text),
                        CliEvent::Ask { reply, .. } => {
                            let _ = reply.send(Decision::Deny);
                        }
                        _ => {}
                    }
                }
                said
            };
            let (end, said) = tokio::join!(turn, collect);
            end.map(|_| said).map_err(|err| err.to_string())
        })?;
        StructuredHelpers::extract_object(&said.join("\n"))
            .map_err(|reason| format!("the instance did not answer with JSON: {reason}"))
    }
}

/// An empty folder for one instance turn; removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!(
            "connor-init-auto-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
