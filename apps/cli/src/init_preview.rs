//! `/init --auto --refresh` of `connor tui`: a scan that says what a run would ask, then
//! the run, whose result stays in memory until the user applies it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use connor_backend::init::{InitHelpers, InitPlan};
use connor_backend::llm::ModelClient;
use connor_backend::scip::ScipIndex;
use serde_json::Value;

use crate::analysis::{Analysis, DEFAULT_WORKERS, Plan, Trouble, Workers};
use crate::auto::{Ask, AutoInit, AutoInput, DEFAULT_ROUNDS, Draft, JsonAsker};
use crate::contracts::Contracts;
use crate::init_auto::ApiAsker;
use crate::init_report::AutoReport;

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
                workers: Workers::new(1),
                dry_run: true,
                legacy: false,
                strict: false,
                only,
                trouble: Trouble::default(),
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

    /// Asks the model; writes only the saved work, never a contract.
    pub(crate) fn run(
        mut self,
        run: PlanRun,
        progress: impl Fn(RunProgress) + Sync,
    ) -> Result<AutoPreview, String> {
        let PlanRun {
            client,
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
                summary: "No new components".into(),
            });
        }
        let plan = match work {
            AutoWork::Changed => &self.changed,
            AutoWork::New => &self.new,
            AutoWork::All => &self.all,
        };
        let source = ReportingModel {
            stop,
            asker: ApiAsker::new(client, model)?,
            progress,
            now: Mutex::new(RunProgress::new(plan, workers, max_calls)),
        };
        let analysis = Analysis {
            source: &source,
            contracts: &self.contracts,
            root: &self.root,
            remaining: max_calls.unwrap_or(usize::MAX).into(),
            tokens: usize::MAX.into(),
            rounds: max_rounds,
            workers: Workers::new(workers),
            dry_run: false,
            legacy: false,
            strict: false,
            only: (work == AutoWork::Changed).then(|| self.selected.clone()),
            trouble: Trouble::default(),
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
            source.progress_now().sent(),
            report.text(&outcome)
        );
        if component.is_none() {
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
    #[cfg(test)]
    pub(crate) fn of_draft(draft: Draft) -> Self {
        Self {
            draft,
            setup: false,
            summary: "2 model requests".into(),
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

    /// Writes every change; after an error, what is not written stays in the preview.
    pub(crate) fn apply(&mut self) -> Result<usize, String> {
        self.draft.apply_preview()
    }

    /// Writes one component's contract; the other changes stay in the preview.
    pub(crate) fn apply_one(&mut self, folder: &str) -> Result<usize, String> {
        self.draft.apply_one(folder)
    }
}

/// Answers that a run needs before it says how long the rest takes.
const ENOUGH_ANSWERS: usize = 8;

/// What a request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Analyze,
    Draft,
    Review,
    Correct,
}

impl Phase {
    /// Each kind of request asks for other fields.
    fn of(ask: &Ask) -> Self {
        let has = |key: &str| ask.schema["properties"].get(key).is_some();
        if has("issues") {
            Self::Review
        } else if has("edits") {
            Self::Correct
        } else if has("range") || has("ranges") {
            Self::Analyze
        } else {
            Self::Draft
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Analyze => "Analyze",
            Self::Draft => "Draft",
            Self::Review => "Review",
            Self::Correct => "Correct",
        }
    }
}

/// How far a run is.
#[derive(Clone, Debug)]
pub(crate) struct RunProgress {
    started: Instant,
    /// The components of the plan.
    components: BTreeSet<String>,
    pub(crate) workers: usize,
    pub(crate) max_calls: Option<usize>,
    /// Requests the plan expects, without corrections and retries.
    pub(crate) estimate: usize,
    pub(crate) answered: usize,
    pub(crate) failed: usize,
    /// Requests that wait for the model, oldest first.
    open: Vec<(usize, Phase, String)>,
    /// The next number for `open`.
    next: usize,
    /// The components with an answer, by phase.
    reached: BTreeSet<(Phase, String)>,
}

impl RunProgress {
    fn new(plan: &Plan, workers: usize, max_calls: Option<usize>) -> Self {
        Self {
            started: Instant::now(),
            components: plan.fill.iter().chain(&plan.review).cloned().collect(),
            workers,
            max_calls,
            estimate: plan.requests,
            answered: 0,
            failed: 0,
            open: Vec::new(),
            next: 0,
            reached: BTreeSet::new(),
        }
    }

    fn begin(&mut self, ask: &Ask) -> usize {
        let id = self.next;
        self.next += 1;
        let target = Self::folders(&ask.user)
            .next()
            // An analysis starts with the label of its first range (`a/lib.rs:1-20`).
            .or_else(|| ask.user.lines().next().map(str::to_string))
            .unwrap_or_default();
        self.open.push((id, Phase::of(ask), target));
        id
    }

    fn end(&mut self, id: usize, ask: &Ask, answered: bool) {
        self.open.retain(|(open, ..)| *open != id);
        if !answered {
            self.failed += 1;
            return;
        }
        self.answered += 1;
        let phase = Phase::of(ask);
        let folders = Self::folders(&ask.user).filter(|f| self.components.contains(f));
        self.reached.extend(folders.map(|folder| (phase, folder)));
    }

    /// The component folders that a request names.
    fn folders(user: &str) -> impl Iterator<Item = String> {
        user.lines().filter_map(|line| {
            if let Some(rest) = line.strip_prefix("### Component `") {
                return rest.strip_suffix('`').map(str::to_string);
            }
            let path = line.strip_prefix("Final contract ")?.strip_suffix(':')?;
            Draft::spec_folder(path)
        })
    }

    /// Requests sent so far.
    pub(crate) fn sent(&self) -> usize {
        self.next
    }

    pub(crate) fn components(&self) -> usize {
        self.components.len()
    }

    /// The components with at least one answer in `phase`.
    pub(crate) fn reached(&self, phase: Phase) -> usize {
        self.reached.iter().filter(|(p, _)| *p == phase).count()
    }

    /// How many requests wait for the model, and what the oldest one is for.
    pub(crate) fn open(&self) -> Option<(usize, Phase, &str)> {
        let (_, phase, target) = self.open.first()?;
        Some((self.open.len(), *phase, target))
    }

    pub(crate) fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started)
    }

    /// About how long the rest of the estimate takes; `None` while it is a guess.
    pub(crate) fn left(&self, now: Instant) -> Option<Duration> {
        let ended = self.answered + self.failed;
        let rest = self.estimate.checked_sub(ended).filter(|rest| *rest > 0)?;
        if ended < ENOUGH_ANSWERS {
            return None;
        }
        let (rest, ended) = (u32::try_from(rest).ok()?, u32::try_from(ended).ok()?);
        Some(self.elapsed(now).checked_mul(rest)? / ended)
    }
}

/// The model, with the progress of the run.
struct ReportingModel<F> {
    stop: tokio::sync::watch::Sender<()>,
    asker: ApiAsker,
    progress: F,
    now: Mutex<RunProgress>,
}

impl<F: Fn(RunProgress)> ReportingModel<F> {
    fn progress_now(&self) -> RunProgress {
        self.now
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Changes the progress and reports it, in the order of the changes.
    fn update<T>(&self, change: impl FnOnce(&mut RunProgress) -> T) -> T {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let out = change(&mut now);
        (self.progress)(now.clone());
        out
    }
}

impl<F: Fn(RunProgress)> JsonAsker for ReportingModel<F> {
    fn ask(&self, ask: &Ask) -> Result<Value, String> {
        let (id, task) = self.update(|now| {
            let id = now.begin(ask);
            let target = now.open.last().map_or("", |(.., target)| target);
            (id, format!("{} · {target}", Phase::of(ask).name()))
        });
        let answer = self.asker.ask_until(ask, self.stop.closed());
        self.update(|now| now.end(id, ask, answer.is_ok()));
        answer.map_err(|e| format!("{task}: {e}"))
    }
}

#[cfg(test)]
impl RunProgress {
    /// A run that started `ago`, of components `c0`, `c1`, …
    pub(crate) fn sample(components: usize, estimate: usize, ago: Duration) -> Self {
        let plan = Plan {
            fill: (0..components).map(|n| format!("c{n}")).collect(),
            review: vec!["c0".to_string()],
            ranges: 0,
            requests: estimate,
        };
        let mut progress = Self::new(&plan, 8, None);
        progress.started = Instant::now().checked_sub(ago).unwrap();
        progress
    }

    /// `count` requests for the review of component `folder`, which end so; `None`: open.
    pub(crate) fn reviews(&mut self, folder: &str, count: usize, answered: Option<bool>) {
        let ask = Ask {
            system: String::new(),
            user: format!("Final contract {folder}/.connor.md:\nx\n"),
            schema: serde_json::json!({ "properties": { "issues": {} } }),
        };
        for _ in 0..count {
            let id = self.begin(&ask);
            if let Some(answered) = answered {
                self.end(id, &ask, answered);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_counts_when_it_is_answered_and_a_component_once() {
        let mut run = RunProgress::sample(3, 40, Duration::from_secs(100));
        assert_eq!(run.components(), 3, "one to fill and to review counts once");
        run.reviews("c0", 3, None);
        assert_eq!((run.sent(), run.answered), (3, 0));
        assert_eq!(run.open(), Some((3, Phase::Review, "c0")));
        run.reviews("c1", 2, Some(true));
        run.reviews("c2", 1, Some(false));
        run.reviews("not-in-the-plan", 1, Some(true));
        assert_eq!((run.answered, run.failed), (3, 1));
        assert_eq!(run.reached(Phase::Review), 1);
        assert_eq!(run.reached(Phase::Draft), 0);
    }

    #[test]
    fn the_time_left_needs_some_answers_and_ends_with_the_estimate() {
        let mut run = RunProgress::sample(1, 40, Duration::from_secs(100));
        run.reviews("c0", 7, Some(true));
        assert_eq!(run.left(Instant::now()), None);
        run.reviews("c0", 3, Some(true));
        let left = run.left(Instant::now()).unwrap().as_secs();
        assert!((300..310).contains(&left), "{left}");
        run.reviews("c0", 30, Some(true));
        assert_eq!(run.left(Instant::now()), None);
    }
}
