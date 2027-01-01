//! `/init --auto --refresh` of `connor tui`: a scan that says what a run would ask, then
//! the run, whose result stays in memory until the user applies it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use connor_backend::init::{InitHelpers, InitPlan};
use connor_backend::llm::ModelClient;
use connor_backend::scip::ScipIndex;
use serde_json::Value;

use crate::analysis::{Analysis, Plan, Trouble};
use crate::auto::{Ask, AutoInit, AutoInput, DEFAULT_ROUNDS, Draft, JsonAsker};
use crate::contracts::Contracts;
use crate::init_auto::ApiAsker;
use crate::init_report::AutoReport;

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
    component: Option<String>,
    /// Components without a complete contract, or whose code changed since.
    selected: BTreeSet<String>,
    pub(crate) changed: Plan,
    pub(crate) all: Plan,
}

/// How to run a plan.
pub(crate) struct PlanRun {
    pub(crate) client: Arc<ModelClient>,
    pub(crate) model: String,
    pub(crate) max_calls: Option<usize>,
    /// Review every contract without a passed review, not only the changed ones.
    pub(crate) all: bool,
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
                remaining: 0.into(),
                tokens: 0.into(),
                rounds: 0,
                dry_run: true,
                legacy: false,
                strict: false,
                only,
                trouble: Trouble::default(),
            }
            .plan(&draft)
        };
        let changed = plan(Some(selected.clone()))?;
        let all = plan(None)?;
        Ok(Scanned::Plan(Box::new(Self {
            root: root.to_path_buf(),
            init,
            component: component.map(str::to_string),
            selected,
            changed,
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

    /// Asks the model; writes only the saved work, never a contract.
    pub(crate) fn run(
        &self,
        run: PlanRun,
        progress: impl Fn(String) + Sync,
    ) -> Result<AutoPreview, String> {
        let PlanRun {
            client,
            model,
            max_calls,
            all,
            stop,
        } = run;
        let plan = if all { &self.all } else { &self.changed };
        let source = ReportingModel {
            stop,
            asker: ApiAsker::new(client, model)?,
            calls: AtomicUsize::new(0),
            progress,
            estimate: plan.requests,
            status: format!(
                "{} to fill · {} to review · limit {}",
                plan.fill.len(),
                plan.review.len(),
                max_calls.map_or_else(|| "none".to_string(), |n| n.to_string())
            ),
        };
        let analysis = Analysis {
            source: &source,
            contracts: &self.contracts,
            root: &self.root,
            remaining: max_calls.unwrap_or(usize::MAX).into(),
            tokens: usize::MAX.into(),
            rounds: DEFAULT_ROUNDS,
            dry_run: false,
            legacy: false,
            strict: false,
            only: (!all && self.component.is_none()).then(|| self.selected.clone()),
            trouble: Trouble::default(),
        };
        let mut outcome = AutoInit::run(
            &AutoInput {
                root: &self.root,
                scip: &ScipIndex::new(),
                dry_run: true,
                component: self.component.as_deref(),
                max_rounds: DEFAULT_ROUNDS,
            },
            &analysis,
        )?;
        let report = AutoReport::finish(&analysis, &mut outcome, true)?;
        let summary = format!(
            "{} model requests\n{}",
            source.calls.load(Ordering::Relaxed),
            report.text(&outcome)
        );
        if self.component.is_none() {
            AutoPreview::gitignore(&self.init, &mut outcome.draft)?;
        }
        Ok(AutoPreview {
            draft: outcome.draft,
            setup: false,
            summary,
        })
    }
}

/// A repository preview owns the exact bytes shown for confirmation.
pub(crate) struct AutoPreview {
    draft: Draft,
    pub(crate) setup: bool,
    pub(crate) summary: String,
}

impl AutoPreview {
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

    pub(crate) fn apply(self) -> Result<usize, String> {
        self.draft.apply_preview()
    }

    /// Writes one component's contract; the other changes stay in the preview.
    pub(crate) fn apply_one(&mut self, folder: &str) -> Result<usize, String> {
        self.draft
            .take(folder)
            .ok_or_else(|| format!("{folder} has no change"))?
            .apply_preview()
    }
}

/// The model, with the progress of the run.
struct ReportingModel<F> {
    stop: tokio::sync::watch::Sender<()>,
    asker: ApiAsker,
    calls: AtomicUsize,
    progress: F,
    estimate: usize,
    status: String,
}

impl<F: Fn(String)> JsonAsker for ReportingModel<F> {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        let count = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        let target = ask
            .user
            .lines()
            .find(|line| line.starts_with("Final contract ") || line.starts_with("### Component "))
            .or_else(|| ask.user.lines().next())
            .unwrap_or_default();
        let has = |key: &str| ask.schema["properties"].get(key).is_some();
        let phase = if has("issues") {
            "Review"
        } else if has("edits") {
            "Correct"
        } else if has("range") || has("ranges") {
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
