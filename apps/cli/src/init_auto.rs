//! `connor init --auto`: picks the model as `connor chat` does (`--provider`, `--model`,
//! `--effort`, the `CONNOR_*` settings, or a CLI instance with `--instance`), runs
//! [`AutoInit`] and prints what changed.

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use connor_backend::acp::client::CliOneShot;
use connor_backend::check::Diagnostic;
use connor_backend::llm::{JsonAskInput, ModelClient, ModelPool, StructuredHelpers, SystemHost};
use connor_backend::scip::ScipIndex;
use serde_json::Value;

use crate::auto::{Ask, AutoInit, AutoInput, AutoOutcome, JsonAsker};
use crate::model::{ModelArgs, ModelHelpers};

/// Tokens one answer may use (a batch of up to six components).
const MAX_TOKENS: u32 = 16_000;

/// What `connor init --auto` reads from its flags.
pub(crate) struct InitAutoArgs<'a> {
    pub(crate) contracts: crate::contracts::Contracts,
    pub(crate) refresh: bool,
    pub(crate) strict: bool,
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
        let analysis = crate::analysis::Analysis {
            source: asker.as_ref(),
            contracts: &args.contracts,
            root: args.root,
            remaining: args.max_calls.into(),
            tokens: args.max_input_tokens.into(),
            rounds: args.max_rounds,
            workers: crate::analysis::Workers::new(args.workers),
            dry_run: args.dry_run,
            legacy: args.scripted.is_some() && !args.strict,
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

    fn run(
        args: &InitAutoArgs<'_>,
        analysis: &crate::analysis::Analysis<'_>,
    ) -> Result<ExitCode, String> {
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
        let gaps = args.contracts.render(&mut outcome.draft, args.refresh)?;
        if (!args.dry_run || args.strict)
            && gaps.is_empty()
            && outcome.populate.skipped.is_empty()
            && !outcome.failed()
        {
            analysis.verify_saved(&outcome.draft, &outcome.populate.filled)?;
        }
        Self::print(&outcome);
        if args.strict
            && (!gaps.is_empty()
                || !outcome.populate.skipped.is_empty()
                || !outcome.notes.is_empty())
        {
            return Err(
                "incomplete evidence or review; rerun init --auto --refresh --strict".into(),
            );
        }
        Ok(if outcome.failed() {
            ExitCode::from(crate::EXIT_FINDINGS)
        } else {
            ExitCode::SUCCESS
        })
    }

    fn asker(args: &InitAutoArgs<'_>) -> Result<Box<dyn JsonAsker + Sync>, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start runtime: {err}"))?;
        if let Some(id) = args.instance {
            // A CLI instance (#513, #671): read-only one-shot turns in an empty folder,
            // every permission refused; the answer is parsed as an API model's.
            let asker = CliOneShot::for_instance(id, &SystemHost).map_err(|reason| {
                format!("{reason}; `connor providers` lists the configured ones")
            })?;
            return Ok(Box::new(ApiAsker {
                client: asker.client(),
                model: String::new(),
                runtime,
            }));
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

/// A model client (an API provider, a script, or a CLI instance) through the structured
/// JSON ask.
struct ApiAsker {
    client: Arc<ModelClient>,
    model: String,
    runtime: tokio::runtime::Runtime,
}

impl JsonAsker for ApiAsker {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        self.ask_until(ask, std::future::pending())
    }
}

impl ApiAsker {
    fn ask_until(&self, ask: &Ask, stop: impl Future<Output = ()>) -> Result<Value, String> {
        self.runtime.block_on(async {
            let input = JsonAskInput {
                client: &self.client,
                model: &self.model,
                system: &ask.system,
                user: &ask.user,
                schema: &ask.schema,
                max_tokens: MAX_TOKENS,
            };
            tokio::select! {
                    biased;
                    () = stop => Err("preview cancelled".to_string()),
                    result = tokio::time::timeout(
                    std::time::Duration::from_secs(180),
                    StructuredHelpers::ask_json(&input),
                ) => result.map_err(|_| "model request timed out")?
            .map_err(|err| format!("the model did not answer: {err}"))
                }
        })
    }
}

/// What the user chose for a preview.
pub(crate) struct PreviewOptions {
    /// Only components whose contract is missing or not filled yet.
    pub(crate) only_new: bool,
    /// Only this component and the ones inside it.
    pub(crate) component: Option<String>,
    pub(crate) workers: usize,
    pub(crate) max_calls: Option<usize>,
    pub(crate) max_rounds: usize,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            only_new: false,
            component: None,
            workers: crate::analysis::DEFAULT_WORKERS,
            max_calls: None,
            max_rounds: crate::auto::DEFAULT_ROUNDS,
        }
    }
}

/// A repository preview owns the exact bytes shown for confirmation.
pub(crate) struct AutoPreview {
    draft: crate::auto::Draft,
    pub(crate) setup: bool,
    pub(crate) summary: String,
}

struct ReportingModel<F> {
    stop: tokio::sync::watch::Sender<()>,
    asker: ApiAsker,
    calls: std::sync::atomic::AtomicUsize,
    progress: F,
    estimate: usize,
    status: String,
}

impl<F: Fn(String)> JsonAsker for ReportingModel<F> {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        let count = self
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let target = ask
            .user
            .lines()
            .find(|line| line.starts_with("Final contract ") || line.starts_with("### Component "))
            .or_else(|| ask.user.lines().next())
            .unwrap_or_default();
        let phase = if ask.schema["properties"].get("issues").is_some() {
            "Review"
        } else if ask.schema["properties"].get("range").is_some()
            || ask.schema["properties"].get("ranges").is_some()
        {
            "Analyze"
        } else {
            "Draft"
        };
        let done = (count - 1)
            .saturating_mul(24)
            .checked_div(self.estimate)
            .unwrap_or(0)
            .min(24);
        let task = format!("{phase} · {}", target.chars().take(140).collect::<String>());
        (self.progress)(format!(
            "{}\n{}{}  {count} / ~{} requests\n{task}",
            self.status,
            "█".repeat(done),
            "░".repeat(24 - done),
            self.estimate
        ));
        self.asker
            .ask_until(ask, self.stop.closed())
            .map_err(|e| format!("{task}: {e}"))
    }
}

impl AutoPreview {
    pub(crate) fn prepare(
        root: &Path,
        (client, model): (Arc<ModelClient>, String),
        options: &PreviewOptions,
        stop: tokio::sync::watch::Sender<()>,
        progress: impl Fn(String) + Sync,
    ) -> Result<Self, String> {
        use crate::auto::Draft;
        let component = options.component.as_deref();
        let scip = ScipIndex::new();
        let plan =
            connor_backend::init::InitHelpers::plan(root, &scip).map_err(|e| e.to_string())?;
        let setup = plan
            .files
            .iter()
            .any(|file| file.path.ends_with(".connor.jsonc"));
        let (mut draft, summary) = if setup {
            let mut draft = Draft::new(root, true);
            for file in &plan.files {
                draft.record(&file.path, None, &file.content);
            }
            (draft,"Create the missing components first. Repeat /init --auto --refresh after applying this setup.".to_string())
        } else {
            progress("Scanning repository evidence…".into());
            let mut log = Vec::new();
            let mut contracts =
                crate::contracts::Contracts::scan_to(root, &scip, &plan, component, &mut log)?;
            if options.only_new && contracts.only_new(root) == 0 {
                return Ok(Self {
                    draft: Draft::new(root, true),
                    setup,
                    summary: "No new components".to_string(),
                });
            }
            let parts: Vec<_> = contracts
                .parts
                .iter()
                .filter(|(folder, _)| contracts.reviews(folder))
                .map(|(_, part)| part)
                .collect();
            let ranges: usize = parts.iter().map(|p| p.chunks.len()).sum();
            let estimate = parts
                .iter()
                .map(|p| crate::analysis::Analysis::groups(&p.chunks).len())
                .sum::<usize>()
                + parts.len()
                + 2 * parts
                    .iter()
                    .map(|p| p.chunks.len().div_ceil(8).max(1))
                    .sum::<usize>();
            let budget = options
                .max_calls
                .map_or_else(|| "unlimited".to_string(), |n| n.to_string());
            let warnings = contracts
                .gaps
                .iter()
                .filter(|g| g.ends_with(": no indexed definitions"))
                .cloned()
                .collect::<Vec<_>>();
            let status = format!(
                "{} {}components · {ranges} ranges · {} workers · limit {budget}\n{} index gaps · source review continues",
                parts.len(),
                if options.only_new { "new " } else { "" },
                options.workers,
                warnings.len()
            );
            progress(status.clone());
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            let source = ReportingModel {
                stop,
                asker: ApiAsker {
                    client,
                    model,
                    runtime,
                },
                calls: 0.into(),
                progress,
                estimate,
                status,
            };
            let analysis = crate::analysis::Analysis {
                source: &source,
                contracts: &contracts,
                root,
                remaining: options.max_calls.unwrap_or(usize::MAX).into(),
                tokens: usize::MAX.into(),
                rounds: options.max_rounds,
                workers: crate::analysis::Workers::new(options.workers),
                dry_run: false,
                legacy: false,
            };
            let mut outcome = AutoInit::run(
                &AutoInput {
                    root,
                    scip: &scip,
                    dry_run: true,
                    component,
                    only_new: options.only_new,
                    max_rounds: options.max_rounds,
                },
                &analysis,
            )?;
            let mut gaps = contracts.render_to(&mut outcome.draft, true, &mut log)?;
            gaps.retain(|g| !warnings.contains(g));
            if outcome.failed()
                || !gaps.is_empty()
                || !outcome.populate.skipped.is_empty()
                || !outcome.notes.is_empty()
            {
                let mut report = Vec::new();
                InitAutoCommand::report(&mut report, &outcome);
                return Err(format!(
                    "Incomplete review. {} {} {} {}",
                    gaps.join(", "),
                    outcome.populate.skipped.join(", "),
                    outcome.notes.join(", "),
                    String::from_utf8_lossy(&report)
                ));
            }
            (source.progress)("Checking final contracts…".into());
            analysis.verify_saved(&outcome.draft, &outcome.populate.filled)?;
            (
                outcome.draft,
                format!(
                    "{} components, {} model requests · {} index warnings\n{}",
                    parts.len(),
                    source.calls.into_inner(),
                    warnings.len(),
                    warnings.join("\n")
                ),
            )
        };
        if !plan.gitignore.is_empty() {
            let mut text = draft.read(".gitignore").unwrap_or_default();
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&plan.gitignore.join("\n"));
            text.push('\n');
            draft.write(".gitignore", &text)?;
        }
        Ok(Self {
            draft,
            setup,
            summary,
        })
    }

    pub(crate) fn diff(&self) -> String {
        self.draft.diff()
    }

    pub(crate) fn apply(self) -> Result<usize, String> {
        self.draft.apply_preview()
    }
}
