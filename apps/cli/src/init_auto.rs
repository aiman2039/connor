//! `connor init --auto`: picks the model as `connor chat` does (`--provider`, `--model`,
//! `--effort`, the `CONNOR_*` settings, or a CLI instance with `--instance`), runs
//! [`AutoInit`] and prints what changed.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use connor_backend::acp::client::CliOneShot;
use connor_backend::check::Diagnostic;
use connor_backend::llm::{
    JsonAskInput, ModelClient, ModelPool, StructuredHelpers, SystemHost, Usage,
};
use connor_backend::scip::ScipIndex;
use serde_json::Value;

use crate::analysis::{Analysis, Trouble};
use crate::auto::{Ask, AutoInit, AutoInput, AutoOutcome, Draft, JsonAsker};
use crate::init_report::AutoReport;
use crate::model::{ModelArgs, ModelHelpers};

/// The longest wait for one answer: its length has no limit.
const REQUEST_TIMEOUT: Duration = Duration::from_mins(15);

/// What `connor init --auto` reads from its flags.
pub(crate) struct InitAutoArgs<'a> {
    pub(crate) contracts: crate::contracts::Contracts,
    pub(crate) refresh: bool,
    pub(crate) strict: bool,
    /// Review every contract without a passed review, not only the changed ones.
    pub(crate) all: bool,
    pub(crate) max_calls: usize,
    pub(crate) max_input_tokens: usize,
    pub(crate) root: &'a Path,
    pub(crate) dry_run: bool,
    pub(crate) component: Option<&'a str>,
    pub(crate) only_new: bool,
    pub(crate) workers: usize,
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
        let analysis = Analysis {
            source: asker.as_ref(),
            contracts: &args.contracts,
            root: args.root,
            remaining: Arc::new(args.max_calls.into()),
            tokens: args.max_input_tokens.into(),
            rounds: args.max_rounds,
            workers: Arc::new(crate::analysis::Workers::new(args.workers)),
            dry_run: args.dry_run,
            legacy: args.scripted.is_some() && !args.strict,
            strict: args.strict,
            only: (!args.strict && !args.all && !args.only_new && args.component.is_none())
                .then(|| args.contracts.changed(&Draft::new(args.root, true))),
            trouble: Trouble::default(),
            watch: None,
            steer: Arc::default(),
        };
        let result = Self::run(args, &analysis);
        let used = |counter: &std::sync::atomic::AtomicUsize| {
            counter.load(std::sync::atomic::Ordering::Relaxed)
        };
        let calls = args.max_calls - used(&analysis.remaining);
        let _ = writeln!(
            std::io::stderr(),
            "{calls} model {}; cost unknown; ~{} input tokens",
            if calls == 1 { "call" } else { "calls" },
            args.max_input_tokens - used(&analysis.tokens)
        );
        if !result.as_ref().is_ok_and(|code| *code == ExitCode::SUCCESS) {
            let _ = writeln!(
                std::io::stderr(),
                "Verification incomplete. After fixing the reported problems, rerun connor init --auto with the same options to reuse saved checkpoints."
            );
        }
        result
    }

    fn run(args: &InitAutoArgs<'_>, analysis: &Analysis<'_>) -> Result<ExitCode, String> {
        let scip = ScipIndex::new();
        let mut outcome = AutoInit::run(
            &AutoInput {
                root: args.root,
                scip: &scip,
                dry_run: args.dry_run,
                component: args.component,
                only_new: args.only_new,
                max_rounds: args.max_rounds,
            },
            analysis,
        )?;
        let report = AutoReport::finish(analysis, &mut outcome, args.refresh)?;
        if !args.dry_run {
            crate::state::SessionData::update_user_files();
        }
        Self::print(&outcome);
        let _ = write!(std::io::stdout(), "{}", report.lines());
        if args.strict
            && (!report.gaps.is_empty()
                || !outcome.populate.skipped.is_empty()
                || !outcome.notes.is_empty())
        {
            return Err(
                "incomplete evidence or review; rerun init --auto --refresh --strict".into(),
            );
        }
        Ok(if outcome.failed() || report.incomplete() {
            ExitCode::from(crate::EXIT_FINDINGS)
        } else {
            ExitCode::SUCCESS
        })
    }

    fn asker(args: &InitAutoArgs<'_>) -> Result<Box<dyn JsonAsker + Sync>, String> {
        if let Some(id) = args.instance {
            // A CLI instance (#513, #671): read-only one-shot turns in an empty folder,
            // every permission refused; the answer is parsed as an API model's.
            let asker = CliOneShot::for_instance(id, &SystemHost).map_err(|reason| {
                format!("{reason}; `connor providers` lists the configured ones")
            })?;
            return Ok(Box::new(ApiAsker::new(asker.client(), String::new())?));
        }
        if let Some(path) = args.scripted {
            let client = crate::chat::ChatCommand::scripted_client(path)?;
            return Ok(Box::new(ApiAsker::new(client, "scripted".to_string())?));
        }
        let settings = ModelHelpers::settings(args.model, &ModelHelpers::env)?;
        ModelHelpers::require_key(settings.provider)?;
        let client = ModelPool::from_env(&settings.effort)
            .client_with_effort(settings.provider, Some(&settings.effort))
            .map_err(|err| err.to_string())?;
        Ok(Box::new(ApiAsker::new(client, settings.model)?))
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
    pub(crate) fn report(out: &mut impl Write, outcome: &AutoOutcome) {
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

/// A model client (an API provider, a script, or a CLI instance) through the structured
/// JSON ask.
pub(crate) struct ApiAsker {
    client: Arc<ModelClient>,
    model: String,
    runtime: tokio::runtime::Runtime,
}

impl JsonAsker for ApiAsker {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        self.ask_until(ask, std::future::pending())
            .map(|(value, _)| value)
    }
}

impl ApiAsker {
    pub(crate) fn new(client: Arc<ModelClient>, model: String) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        Ok(Self {
            client,
            model,
            runtime,
        })
    }

    /// The answer and the tokens it took; `stop` cancels the request.
    pub(crate) fn ask_until(
        &self,
        ask: &Ask,
        stop: impl Future<Output = ()>,
    ) -> Result<(Value, Usage), String> {
        self.runtime.block_on(async {
            let input = JsonAskInput {
                client: &self.client,
                model: &self.model,
                system: &ask.system,
                user: &ask.user,
                schema: &ask.schema,
                max_tokens: 0,
            };
            tokio::select! {
                    biased;
                    () = stop => Err("preview cancelled".to_string()),
                    result = tokio::time::timeout(
                    REQUEST_TIMEOUT,
                    StructuredHelpers::ask_json_counted(&input),
                ) => result.map_err(|_| "model request timed out")?
            .map_err(|err| format!("the model did not answer: {err}"))
                }
        })
    }
}
