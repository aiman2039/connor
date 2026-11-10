//! `connor init --auto` (#534): takes a repo from nothing to filled-in specs.
//!
//! 1. `connor init`: the deterministic `.connor.jsonc`, `.connor.md` and `AGENTS.md`.
//! 2. `connor check --fix --fix-uses`: the mechanical fixes.
//! 3. The populate pass ([`populate`]): the model writes the prose sections and proposes
//!    invariants, which become `unverified "…" reason "proposed by model"` lines.
//! 4. The rule pass ([`rules`]): the model's `never`, `effects` and `layer` lines and
//!    `expose` from today's uses, each kept only when `connor check` passes with it
//!    ([`gate`]).
//!
//! This component never calls a model itself: the CLI hands it a [`JsonAsker`]. It writes
//! only `.connor.md` files (and what `connor init` / `--fix` write), never source code,
//! and never `status`, `factsHash` or `facts`. A dry run keeps every change in a [`Draft`].

mod draft;
mod gate;
mod populate;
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
use rules::Rules;
pub use rules::RulesOutcome;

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
    fn ask(&self, ask: &Ask) -> Result<Value, String>;
}

/// What the run works on.
pub struct AutoInput<'a> {
    pub root: &'a Path,
    pub scip: &'a ScipIndex,
    /// Keep every change in memory; write nothing.
    pub dry_run: bool,
    /// Only this component folder and the components inside it.
    pub component: Option<&'a str>,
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
    /// Notes for the user (steps a dry run cannot take).
    pub notes: Vec<String>,
    /// The findings `connor check` reports at the end.
    pub findings: Vec<Diagnostic>,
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
        } = *input;
        let err = |e: connor_backend::error::BackendError| e.to_string();
        let mut draft = Draft::new(root, dry_run);
        let mut notes = Vec::new();
        let plan = InitHelpers::plan(root, scip).map_err(err)?;
        if !dry_run {
            InitHelpers::write(root, &plan).map_err(err)?;
        }
        for file in &plan.files {
            draft.record(&file.path, None, &file.content);
        }
        let created: Vec<String> = plan.files.iter().map(|f| f.path.clone()).collect();
        let mut fixed = Vec::new();
        if dry_run && plan.files.iter().any(|f| f.path.ends_with(META_FILE)) {
            notes.push(
                "dry run: the new components exist only after `connor init` writes them; run without --dry-run to fill them".to_string(),
            );
        } else {
            let report = CheckHelpers::run(root, scip, CheckMode::AllStages).map_err(err)?;
            let fixes = FixHelpers::plan(root, scip, &report, FixOptions { add_uses: true })
                .map_err(err)?;
            if !dry_run {
                FixHelpers::write(root, &fixes).map_err(err)?;
            }
            for change in &fixes.changes {
                draft.record(&change.path, change.before.clone(), &change.after);
            }
            fixed = fixes
                .fixed
                .iter()
                .map(|f| format!("[{}] {}: {}", f.code, f.file, f.change))
                .collect();
        }
        let components = CheckHelpers::component_list(root).map_err(err)?;
        let folders: Vec<&str> = components.iter().map(|c| c.folder.as_str()).collect();
        let edges = CheckHelpers::dependencies(root, scip, &folders).map_err(err)?;
        let populate = Populate {
            root,
            asker,
            components: &components,
            edges: &edges,
            only: component,
        }
        .run(&mut draft)?;
        let gate = Gate { root, scip };
        let mut findings = gate.findings(&draft, &[])?;
        let names: Vec<String> = components.iter().map(|c| c.folder.clone()).collect();
        let rules = Rules {
            gate: &gate,
            folders: &names,
        }
        .run(&mut draft, &mut findings, &populate.proposals)?;
        Ok(AutoOutcome {
            draft,
            created,
            fixed,
            populate,
            rules,
            notes,
            findings,
        })
    }
}
