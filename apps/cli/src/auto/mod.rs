//! `connor init --auto` (#534): takes a repo from nothing to filled-in specs.
//!
//! 1. `connor init`: the deterministic `.connor.jsonc`, `.connor.md` and `AGENTS.md`.
//! 2. `connor check --fix --fix-uses`: the mechanical fixes.
//! 3. The populate pass ([`populate`]): the model writes the prose sections and proposes
//!    invariants, which become `unverified "…" reason "proposed by model"` lines.
//! 4. The rule pass ([`rules`]): the model's `never`, `effects` and `layer` lines and
//!    `expose` from today's uses, each kept only when `connor check` passes with it
//!    ([`gate`]).
//! 5. The repair loop ([`repair`]): findings in spec lines the run wrote, and coverage
//!    gaps of the components it filled, go back to the model for up to `max_rounds`
//!    rounds; a change is kept only when the check passes with it.
//!
//! This component never calls a model itself: the CLI hands it a [`JsonAsker`]. It writes
//! only `.connor.md` files (and what `connor init` / `--fix` write), never source code,
//! never `status`, `factsHash` or `facts`, never `allow` and never a baseline. A dry run
//! keeps every change in a [`Draft`].

mod draft;
mod gate;
mod populate;
mod repair;
#[cfg(test)]
mod repair_tests;
mod rules;
#[cfg(test)]
mod rules_tests;
#[cfg(test)]
mod tests;

use std::path::Path;

use connor_backend::check::{CheckHelpers, CheckMode, Diagnostic};
use connor_backend::fix::{FixHelpers, FixOptions};
use connor_backend::init::InitHelpers;
use connor_backend::scip::ScipIndex;
use connor_backend::scope::META_FILE;
use serde_json::Value;

pub use draft::Draft;
use gate::Gate;
use populate::Populate;
pub use populate::PopulateOutcome;
use repair::Repair;
pub use repair::RepairOutcome;
use rules::Rules;
pub use rules::RulesOutcome;

/// Repair rounds when the user names no other number.
pub const DEFAULT_ROUNDS: usize = 3;

/// One question whose answer must be a JSON object.
#[derive(Clone, Debug)]
pub struct Ask {
    pub system: String,
    pub user: String,
    /// JSON Schema of the answer.
    pub schema: Value,
}

/// The model the user chose. It only answers; it never touches files.
pub trait JsonAsker {
    fn evidence(&self, _folder: &str) -> Result<String, String> {
        Ok(String::new())
    }
    /// The evidence of each folder, in order.
    /// A failure ends it, unless the run [`Self::keeps_going`].
    fn evidence_all(&self, folders: &[&str]) -> Result<Vec<Result<String, String>>, String> {
        folders
            .iter()
            .map(|folder| match self.evidence(folder) {
                Err(reason) if !self.keeps_going() => Err(reason),
                found => Ok(found),
            })
            .collect()
    }
    fn ask(&self, ask: &Ask) -> Result<Value, String>;
    /// True when a component that fails is reported and the run goes on with the others.
    fn keeps_going(&self) -> bool {
        false
    }
    /// Asks that do not need each other's answers, each answer with the index of its ask.
    /// After an error that is no rejected review, the asks not sent yet have no answer.
    fn ask_all(&self, asks: &[Ask]) -> Vec<(usize, Result<Value, String>)> {
        let mut answers = Vec::new();
        for (index, ask) in asks.iter().enumerate() {
            let answer = self.ask(ask);
            let stop = answer.as_ref().is_err_and(|reason| !rejected(reason));
            answers.push((index, answer));
            if stop {
                break;
            }
        }
        answers
    }
}

/// True for the error of a draft its review rejected: the other drafts go on.
pub fn rejected(reason: &str) -> bool {
    reason.starts_with("review failed:") || reason.starts_with("review repair made no progress")
}

/// What the run works on.
pub struct AutoInput<'a> {
    pub root: &'a Path,
    pub scip: &'a ScipIndex,
    /// Keep every change in memory; write nothing.
    pub dry_run: bool,
    /// Only this component folder and the components inside it.
    pub component: Option<&'a str>,
    /// Leave the components whose contract is filled as they are.
    pub only_new: bool,
    /// Repair rounds at most (0: no repair).
    pub max_rounds: usize,
}

/// What the run did.
pub struct AutoOutcome {
    pub draft: Draft,
    /// Files `connor init` created (or would create).
    pub created: Vec<String>,
    /// What the mechanical fixes did, one line each.
    pub fixed: Vec<String>,
    pub populate: PopulateOutcome,
    /// The proposed rule lines kept and dropped.
    pub rules: RulesOutcome,
    pub repair: RepairOutcome,
    /// Notes for the user (steps a dry run cannot take).
    pub notes: Vec<String>,
    /// The findings `connor check` reports at the end.
    pub findings: Vec<Diagnostic>,
}

impl AutoOutcome {
    /// True when an error finding is left (warnings do not count).
    pub fn failed(&self) -> bool {
        self.findings.iter().any(|d| !d.code.is_warning())
    }
}

/// What `connor init` and the mechanical fixes did.
struct Bootstrap {
    created: Vec<String>,
    fixed: Vec<String>,
    notes: Vec<String>,
}

pub struct AutoInit;

impl AutoInit {
    /// Blocking (runs the indexers and the model asks).
    pub fn run(input: &AutoInput<'_>, asker: &dyn JsonAsker) -> Result<AutoOutcome, String> {
        let AutoInput {
            root,
            scip,
            dry_run,
            component,
            only_new,
            max_rounds,
        } = *input;
        let mut draft = Draft::new(root, dry_run);
        let Bootstrap {
            created,
            fixed,
            notes,
        } = Self::bootstrap(root, scip, &mut draft, component)?;
        let components = CheckHelpers::component_list(root).map_err(|e| e.to_string())?;
        let folders: Vec<&str> = components.iter().map(|c| c.folder.as_str()).collect();
        let edges = CheckHelpers::dependencies(root, scip, &folders).map_err(|e| e.to_string())?;
        let populate = draft.stage(|staged| {
            Populate {
                root,
                asker,
                components: &components,
                edges: &edges,
                only: component,
                only_new,
            }
            .run(staged)
        })?;
        let gate = Gate { root, scip };
        let mut findings = gate.findings(&draft, &[])?;
        let names: Vec<String> = components.iter().map(|c| c.folder.clone()).collect();
        let rules_pass = Rules {
            gate: &gate,
            folders: &names,
        };
        let rules = rules_pass.run(&mut draft, &mut findings, &populate.proposals)?;
        let repair = Repair {
            gate: &gate,
            rules: &rules_pass,
            asker,
            filled: &populate.filled,
            max_rounds,
        }
        .run(&mut draft, &mut findings)?;
        Ok(AutoOutcome {
            draft,
            created,
            fixed,
            populate,
            rules,
            repair,
            notes,
            findings,
        })
    }

    /// `connor init`, then `connor check --fix --fix-uses` (not in a dry run that would
    /// create components: they do not exist yet).
    fn bootstrap(
        root: &Path,
        scip: &ScipIndex,
        draft: &mut Draft,
        component: Option<&str>,
    ) -> Result<Bootstrap, String> {
        let err = |e: connor_backend::error::BackendError| e.to_string();
        let dry_run = draft.dry_run();
        let mut plan = InitHelpers::plan(root, scip).map_err(err)?;
        if let Some(scope) = component.filter(|s| *s != ".") {
            plan.files
                .retain(|f| f.path.starts_with(&format!("{scope}/")));
            plan.gitignore.clear();
        }
        if !dry_run {
            InitHelpers::write(root, &plan).map_err(err)?;
        }
        for file in &plan.files {
            draft.record(&file.path, None, &file.content);
        }
        let created: Vec<String> = plan.files.iter().map(|f| f.path.clone()).collect();
        if dry_run && plan.files.iter().any(|f| f.path.ends_with(META_FILE)) {
            return Ok(Bootstrap {
                created,
                fixed: Vec::new(),
                notes: vec![
                    "dry run: the new components exist only after `connor init` writes them; run without --dry-run to fill them".to_string(),
                ],
            });
        }
        if component.is_some() {
            return Ok(Bootstrap {
                created,
                fixed: vec![],
                notes: vec![],
            });
        }
        let report = CheckHelpers::run(root, scip, CheckMode::AllStages).map_err(err)?;
        let mut fixes =
            FixHelpers::plan(root, scip, &report, FixOptions { add_uses: true }).map_err(err)?;
        // Mechanical fixes must never rewrite owner metadata or existing intent.
        fixes.changes.retain(|change| {
            created.contains(&change.path) && Draft::spec_folder(&change.path).is_some()
        });
        fixes
            .fixed
            .retain(|fix| fixes.changes.iter().any(|change| change.path == fix.file));
        if !dry_run {
            FixHelpers::write(root, &fixes).map_err(err)?;
        }
        for change in &fixes.changes {
            draft.record(&change.path, change.before.clone(), &change.after);
        }
        let fixed = fixes
            .fixed
            .iter()
            .map(|f| format!("[{}] {}: {}", f.code, f.file, f.change))
            .collect();
        Ok(Bootstrap {
            created,
            fixed,
            notes: Vec::new(),
        })
    }
}
