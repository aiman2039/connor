//! `/init --auto --refresh` of `connor tui`: a scan that says what a run would ask, then
//! the run, whose result stays in memory until the user applies it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, PoisonError};

use connor_backend::init::{InitHelpers, InitPlan};
use connor_backend::llm::ModelClient;
use connor_backend::scip::ScipIndex;
use serde_json::Value;

use crate::analysis::{Analysis, DEFAULT_WORKERS, Plan, Trouble, Workers};
use crate::auto::{Ask, AutoInit, AutoInput, DEFAULT_ROUNDS, Draft, JsonAsker};
use crate::contracts::Contracts;
use crate::init_auto::ApiAsker;
use crate::init_report::AutoReport;
use crate::init_run::{Event, RunControl, RunProgress, Shared};
use crate::init_steer::Steer;

/// Which components the model works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutoWork {
    /// Without a complete contract, or whose code changed since.
    Changed,
    /// Only those whose contract is missing or not filled yet.
    New,
    /// Every contract without a passed review.
    All,
}

/// What the user chose for a preview.
pub(crate) struct PreviewOptions {
    /// `None`: the user chooses after the scan.
    pub(crate) work: Option<AutoWork>,
    /// Only this component and the ones inside it.
    pub(crate) component: Option<String>,
    pub(crate) workers: usize,
    pub(crate) max_calls: Option<usize>,
    pub(crate) max_rounds: usize,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            work: None,
            component: None,
            workers: DEFAULT_WORKERS,
            max_calls: None,
            max_rounds: DEFAULT_ROUNDS,
        }
    }
}

/// What the scan found.
pub(crate) enum Scanned {
    /// Components are missing: a preview that creates them, made without a model.
    Setup(AutoPreview),
    Plan(Box<AutoPlan>),
}

/// The scanned repo and what a run would ask.
pub(crate) struct AutoPlan {
    root: PathBuf,
    init: InitPlan,
    contracts: Contracts,
    /// Components without a complete contract, or whose code changed since.
    selected: BTreeSet<String>,
    pub(crate) changed: Plan,
    pub(crate) new: Plan,
    pub(crate) all: Plan,
}

/// How to run a plan.
pub(crate) struct PlanRun {
    pub(crate) client: Arc<ModelClient>,
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) options: PreviewOptions,
    pub(crate) work: AutoWork,
    /// Closes when the user stops the run.
    pub(crate) stop: tokio::sync::watch::Sender<()>,
}

/// A scan asks no model.
struct NoModel;

impl JsonAsker for NoModel {
    fn ask(&self, _: &Ask) -> Result<Value, String> {
        Err("the scan asks no model".into())
    }
}

impl AutoPlan {
    /// Reads the code and the saved work; asks no model and writes nothing.
    pub(crate) fn scan(root: &Path, component: Option<&str>) -> Result<Scanned, String> {
        let scip = ScipIndex::new();
        let init = InitHelpers::plan(root, &scip).map_err(|e| e.to_string())?;
        if init.files.iter().any(|f| f.path.ends_with(".connor.jsonc")) {
            let mut draft = Draft::new(root, true);
            for file in &init.files {
                draft.record(&file.path, None, &file.content);
            }
            AutoPreview::gitignore(&init, &mut draft)?;
            return Ok(Scanned::Setup(AutoPreview {
                draft,
                setup: true,
                open: BTreeSet::new(),
                stopped: None,
                summary: "Create the missing components first. Repeat /init --auto --refresh after applying this setup.".into(),
            }));
        }
        let contracts = Contracts::scan_to(root, &scip, &init, component, &mut Vec::new())?;
        let draft = Draft::new(root, true);
        let selected = contracts.changed(&draft);
        let plan = |only| {
            Analysis {
                source: &NoModel,
                contracts: &contracts,
                root,
                remaining: Arc::default(),
                tokens: 0.into(),
                rounds: 0,
                workers: Workers::new(1).into(),
                dry_run: true,
                legacy: false,
                strict: false,
                only,
                trouble: Trouble::default(),
                watch: None,
                steer: Arc::default(),
            }
            .plan(&draft)
        };
        let changed = plan(Some(selected.clone()))?;
        let new = plan(Some(contracts.unfilled(&draft)))?;
        let all = plan(None)?;
        Ok(Scanned::Plan(Box::new(Self {
            root: root.to_path_buf(),
            init,
            selected,
            changed,
            new,
            all,
            contracts,
        })))
    }

    pub(crate) fn summary(&self) -> String {
        let line = |name: &str, plan: &Plan| {
            format!(
                "{name}: {} to fill, {} to review · {} source ranges · ~{} requests",
                plan.fill.len(),
                plan.review.len(),
                plan.ranges,
                plan.requests
            )
        };
        let mut lines = vec![
            format!("{} components scanned", self.contracts.parts.len()),
            line("Changed", &self.changed),
            line("New", &self.new),
            line("All", &self.all),
            String::new(),
        ];
        for (verb, folders) in [
            ("Fill", &self.changed.fill),
            ("Review", &self.changed.review),
        ] {
            lines.extend(folders.iter().map(|f| format!("{verb} {f}")));
        }
        lines.join("\n")
    }

    /// Asks the model; writes only the saved work, never a contract. `started` gets the
    /// hold on the run before the first request.
    pub(crate) fn run(
        mut self,
        run: PlanRun,
        started: impl FnOnce(RunControl),
    ) -> Result<AutoPreview, String> {
        let PlanRun {
            client,
            provider,
            model,
            options,
            work,
            stop,
        } = run;
        let PreviewOptions {
            component,
            workers,
            max_calls,
            max_rounds,
            ..
        } = options;
        let only_new = work == AutoWork::New;
        if only_new && self.contracts.only_new(&self.root) == 0 {
            return Ok(AutoPreview {
                draft: Draft::new(&self.root, true),
                setup: false,
                open: BTreeSet::new(),
                stopped: None,
                summary: "No new components".into(),
            });
        }
        let plan = match work {
            AutoWork::Changed => &self.changed,
            AutoWork::New => &self.new,
            AutoWork::All => &self.all,
        };
        let progress = Shared::new(RunProgress::new(
            plan,
            workers,
            max_calls,
            (&provider, &model),
        ));
        let workers = Arc::new(Workers::changeable(workers));
        let steer = Arc::new(Steer::of_user(Shared::ranges(&self.contracts)));
        let source = ReportingModel {
            stop,
            asker: Mutex::new(Arc::new(ApiAsker::new(client, model)?)),
            progress: progress.clone(),
            steer: steer.clone(),
        };
        let remaining = Arc::new(AtomicUsize::new(max_calls.unwrap_or(usize::MAX)));
        started(RunControl {
            root: self.root.clone(),
            progress: progress.clone(),
            workers: workers.clone(),
            steer: steer.clone(),
            remaining: remaining.clone(),
        });
        let watch = |event: Event<'_>| progress.lock().see(&event);
        let analysis = Analysis {
            source: &source,
            contracts: &self.contracts,
            root: &self.root,
            remaining,
            tokens: usize::MAX.into(),
            rounds: max_rounds,
            workers,
            dry_run: false,
            legacy: false,
            strict: false,
            only: (work == AutoWork::Changed).then(|| self.selected.clone()),
            trouble: Trouble::default(),
            watch: Some(&watch),
            steer,
        };
        let mut outcome = AutoInit::run(
            &AutoInput {
                root: &self.root,
                scip: &ScipIndex::new(),
                dry_run: true,
                component: component.as_deref(),
                only_new,
                max_rounds,
            },
            &analysis,
        )?;
        let report = AutoReport::finish(&analysis, &mut outcome, true)?;
        let summary = format!(
            "{} model requests\n{}",
            progress.lock().sent(),
            report.text(&outcome)
        );
        if component.is_none() {
            AutoPreview::gitignore(&self.init, &mut outcome.draft)?;
        }
        let (open, stopped) = report.open();
        Ok(AutoPreview {
            draft: outcome.draft,
            setup: false,
            open,
            stopped,
            summary,
        })
    }
}

/// A repository preview owns the exact bytes shown for confirmation.
pub(crate) struct AutoPreview {
    draft: Draft,
    pub(crate) setup: bool,
    pub(crate) summary: String,
    /// Components whose review left issues that the model did not solve.
    open: BTreeSet<String>,
    /// Why the run ended before all components were done.
    stopped: Option<String>,
}

/// What [`AutoPreview::apply`] did.
#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub(crate) files: usize,
    /// Files that changed since the run started: they stay as they are.
    pub(crate) stale: Vec<String>,
}

impl AutoPreview {
    #[cfg(test)]
    pub(crate) fn of_draft(draft: Draft) -> Self {
        Self {
            draft,
            setup: false,
            summary: "2 model requests".into(),
            open: BTreeSet::new(),
            stopped: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_open(self, folder: &str) -> Self {
        Self {
            open: BTreeSet::from([folder.to_string()]),
            ..self
        }
    }

    fn gitignore(init: &InitPlan, draft: &mut Draft) -> Result<(), String> {
        if init.gitignore.is_empty() {
            return Ok(());
        }
        let mut text = draft.read(".gitignore").unwrap_or_default();
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&init.gitignore.join("\n"));
        text.push('\n');
        draft.write(".gitignore", &text).map(|_| ())
    }

    pub(crate) fn diff(&self) -> String {
        self.draft.diff()
    }

    /// The components whose contract changes.
    pub(crate) fn components(&self) -> Vec<String> {
        self.draft
            .changed()
            .into_iter()
            .filter_map(Draft::spec_folder)
            .collect()
    }

    /// The contracts to write, and how many of them have open points.
    pub(crate) fn counts(&self) -> (usize, usize) {
        let components = self.components();
        let open = components.iter().filter(|f| self.open.contains(*f)).count();
        (components.len(), open)
    }

    /// The result of the run in one or two lines.
    pub(crate) fn headline(&self) -> String {
        if self.setup {
            return self.summary.clone();
        }
        let (all, open) = self.counts();
        let mut text = match all {
            1 => "1 contract is ready to apply".to_string(),
            n => format!("{n} contracts are ready to apply"),
        };
        if open > 0 {
            text.push_str(&format!(", {open} with open points"));
        }
        text.push('.');
        if let Some(reason) = &self.stopped {
            text.push_str(&format!(
                "\nThe run stopped early: {reason}. The next run does the rest."
            ));
        }
        text
    }

    /// Writes every change; after an error, what is not written stays in the preview. One
    /// contract that changed since does not stop the others; a setup is all or nothing.
    pub(crate) fn apply(&mut self) -> Result<Applied, String> {
        let stale = if self.setup {
            Vec::new()
        } else {
            self.draft.drop_stale()
        };
        let files = self.draft.apply_preview()?;
        Ok(Applied { files, stale })
    }

    /// Leaves out the contracts with open points: the next run works on them again.
    pub(crate) fn drop_open(&mut self) {
        for folder in std::mem::take(&mut self.open) {
            self.draft.forget(&Draft::spec_path(&folder));
        }
    }

    /// Writes one component's contract; the other changes stay in the preview.
    pub(crate) fn apply_one(&mut self, folder: &str) -> Result<usize, String> {
        self.draft.apply_one(folder)
    }
}

/// The model, with the progress of the run.
struct ReportingModel {
    stop: tokio::sync::watch::Sender<()>,
    asker: Mutex<Arc<ApiAsker>>,
    progress: Shared,
    steer: Arc<Steer>,
}

impl ReportingModel {
    /// The model for the next request: the user can change it during the run.
    fn asker(&self) -> Result<Arc<ApiAsker>, String> {
        let mut asker = self.asker.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((client, model)) = self.steer.new_model() {
            *asker = Arc::new(ApiAsker::new(client, model)?);
        }
        Ok(asker.clone())
    }
}

impl JsonAsker for ReportingModel {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        let asker = self.asker()?;
        self.progress.request(ask, &self.steer.ranges, || {
            asker.ask_until(ask, self.stop.closed())
        })
    }
}
