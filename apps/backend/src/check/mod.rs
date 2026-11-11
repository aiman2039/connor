//! `connor check`: verifies a repo against Connor's component rules.
//!
//! A component is a folder with a `.connor.jsonc` file. Every finding fails the check unless
//! an `allow` entry with a reason covers it or its code is a warning.

mod allow;
mod baseline;
mod callgraph;
mod claims;
mod components;
mod compose;
mod consistency;
mod coverage;
mod cycles;
mod deps;
mod diagnostic;
mod drift;
mod evidence;
mod explain;
mod exposed;
mod flows;
mod forbid;
mod history;
mod layers;
mod list;
mod machines;
mod packages;
mod reach;
mod review;
mod scoped;
mod transitive;
mod unindexed;

use std::path::Path;

use allow::AllowHelpers;
pub use allow::ExpiringAllow;
pub use baseline::{Baseline, BaselineDiff, BaselineHelpers};
pub use claims::{Claim, ClaimKind, Exception, Snapshot, Verdict, WitnessHop};
use claims::{ClaimHelpers, ClaimsInput};
pub use components::Component;
use components::ComponentHelpers;
pub use compose::{
    TraceBreak, TraceFields, TraceStream, TraceVerifier, TraceVerifyInput, TraceVerifyReport,
};
use consistency::ConsistencyHelpers;
pub use coverage::{COVERAGE_FILE, Coverage, CoverageGap, RuleCoverage};
use coverage::{CoverageHelpers, EntryInput};
use cycles::CycleHelpers;
pub use cycles::{Cycle, CycleEdge};
use deps::DependencyHelpers;
pub use diagnostic::{Code, Diagnostic, Stage};
use drift::DriftHelpers;
pub use evidence::{
    EvidenceGuard, EvidenceMode, EvidenceRunner, EvidenceSummary, EvidenceTier, MUTANTS_INSTALL,
    MutantCounts, MutantsHelpers, MutantsProgress, MutantsReport, MutantsRequest, RunOutput,
};
use evidence::{HoldsHelpers, StageExtras, StatementClaims};
use exposed::ExposeHelpers;
use flows::FlowHelpers;
use forbid::{ForbidCheck, ForbidHelpers};
pub use history::{CheckHistory, FindingsTrend, HistoryEntry, TrendCommit};
use layers::LayerHelpers;
pub use list::ComponentSummary;
use machines::{MachineCheck, MachineHelpers};
use packages::{PackageCheck, PackageHelpers};
pub use review::ComponentFacts;
use review::{FactsInput, ReviewHelpers};
pub use scoped::{CheckTarget, ComponentFindings, TouchedFindings};
use transitive::TransitiveHelpers;
pub use unindexed::NotIndexed;
use unindexed::UnindexedHelpers;

use crate::api::{ApiBaseline, ApiHelpers};
use crate::error::BackendError;
use crate::scip::ScipIndex;
use crate::spec::SpecDate;

/// Result of one check run. Both lists are sorted, so output is deterministic.
#[derive(Clone, Debug)]
pub struct CheckReport {
    pub components: Vec<Component>,
    pub diagnostics: Vec<Diagnostic>,
    /// The stage the run stopped after, when later stages did not run. `None` when
    /// every stage ran.
    pub stopped_at: Option<Stage>,
    /// How each SCIP index was obtained; empty when no stage needed the code facts.
    pub index: Vec<crate::scip::IndexStatus>,
    /// Cycles that C0015 reports here (not the allowed ones); the chart draws them.
    pub cycles: Vec<Cycle>,
    /// One verdict per spec claim, sorted by component and line.
    pub claims: Vec<Claim>,
    /// Findings that an `allow` covers.
    pub exceptions: Vec<Exception>,
    /// What this report was computed from.
    pub snapshot: Snapshot,
    /// What the specs cover, rule by rule (`connor check -v`, the chart).
    pub coverage: Coverage,
    /// Indexes not built because their indexer is not installed, with the components
    /// they cover. Their rules are unchecked, so the run did not verify everything.
    pub not_indexed: Vec<NotIndexed>,
}

/// How many stages one check run reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckMode {
    /// Stop after the first stage with findings (the `connor check` default).
    FirstFailingStage,
    /// Run every stage and report every finding (`connor check --all`, the web UI).
    AllStages,
}

/// What `connor approve` did for one component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub folder: String,
    /// The stored fingerprint.
    pub fingerprint: String,
    /// What changed since the last approval: `None` for the first, empty for no change.
    pub changes: Option<String>,
}

/// What one check run reads besides the repo.
#[derive(Clone, Debug)]
pub struct CheckOptions {
    pub mode: CheckMode,
    /// Today's date, `YYYY-MM-DD` (UTC): an `allow` with an earlier `until` has expired.
    /// An input, so the same repo and date always give the same report.
    pub today: String,
    /// Whether the `holds` evidence tests run (`--evidence`, the turn gate).
    pub evidence: EvidenceMode,
}

pub struct CheckHelpers;

/// A folder `connor check` reports as C0001 (a manifest or code, no `.connor.jsonc`, not allowed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uncovered {
    pub folder: String,
    /// Repo-relative path of the manifest, when a manifest marks the folder.
    pub manifest: Option<String>,
}

/// The repo's component folders and the folders `connor check` wants to be components.
#[derive(Clone, Debug)]
pub struct FolderLayout {
    /// Folders with a `.connor.jsonc` file, sorted (`.` first).
    pub components: Vec<String>,
    pub uncovered: Vec<Uncovered>,
    /// Components `connor check` reports as C0014 (and no `allow` covers).
    pub oversized: Vec<String>,
}

/// Valid specs of all components, plus how many specs failed to parse.
pub struct SpecSet {
    pub specs: Vec<crate::spec::Spec>,
    pub invalid: usize,
}

impl CheckReport {
    /// True when a finding fails the check (warnings do not).
    pub fn failed(&self) -> bool {
        self.diagnostics.iter().any(|d| !d.code.is_warning())
    }

    /// True when some code was not indexed (an indexer is not installed): the run did not
    /// verify the rules of those components.
    pub fn unverified(&self) -> bool {
        !self.not_indexed.is_empty()
    }
}

impl CheckHelpers {
    /// Writes `.connor.md` for every component that has a valid `.connor.jsonc` and no spec,
    /// moving `declaredDeps` / `allow` into it, and moves the prose `spec` statements of
    /// every component into its block as `unverified` lines. Returns the changed folders.
    pub fn migrate_specs(workspace_root: &Path) -> Result<Vec<String>, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        let mut migrated = Vec::new();
        for component in &loaded.components {
            let Some(meta) = &component.meta else {
                continue;
            };
            if crate::spec::MigrateHelpers::migrate(workspace_root, &component.folder, meta)?
                != crate::spec::MigrateOutcome::HasSpec
            {
                migrated.push(component.folder.clone());
            }
        }
        Ok(migrated)
    }

    /// Component folders and the C0001 folders, as `connor check` sees them. No indexers.
    pub fn layout(workspace_root: &Path) -> Result<FolderLayout, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        let mut raw = ComponentHelpers::missing_connor(&folders);
        raw.extend(ComponentHelpers::oversized(workspace_root, &folders));
        let found = AllowHelpers::apply(&loaded.components, raw, &SpecDate::today());
        let oversized = found
            .iter()
            .filter(|d| d.code == Code::C0014)
            .filter_map(|d| d.target.clone())
            // A finding for one big file has the file as its target, not a component.
            .filter(|target| loaded.components.iter().any(|c| &c.folder == target))
            .collect();
        let uncovered = found
            .into_iter()
            .filter(|d| d.code == Code::C0001)
            .filter_map(|d| {
                let manifest = ComponentHelpers::is_manifest(&d.file).then_some(d.file);
                Some(Uncovered {
                    folder: d.target?,
                    manifest,
                })
            })
            .collect();
        Ok(FolderLayout {
            components: loaded.components.into_iter().map(|c| c.folder).collect(),
            uncovered,
            oversized,
        })
    }

    /// Blocking: the real (from, to) dependencies between `folders`, as `connor check`
    /// collects them (SCIP and `cargo metadata`). Sorted, one per pair.
    pub fn dependencies(
        workspace_root: &Path,
        scip: &ScipIndex,
        folders: &[&str],
    ) -> Result<Vec<(String, String)>, BackendError> {
        let graph = DependencyHelpers::load_scip_partial(workspace_root, scip)?;
        let edges = DependencyHelpers::collect(workspace_root, &graph, folders)?;
        Ok(edges.into_iter().map(|e| (e.from, e.to)).collect())
    }

    /// Every component folder (no indexers).
    fn folder_names(workspace_root: &Path) -> Result<Vec<String>, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        Ok(loaded.components.into_iter().map(|c| c.folder).collect())
    }

    /// Blocking: what changed in each component's public API since `connor-api.json`, with
    /// its semver class and the users of each removed or changed item (`connor api diff`).
    /// `None` when the repo has no baseline file.
    pub fn api_drift(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<Option<Vec<crate::api::ComponentDrift>>, BackendError> {
        let folders = Self::folder_names(workspace_root)?;
        let names: Vec<&str> = folders.iter().map(String::as_str).collect();
        let graph = DependencyHelpers::load_scip(workspace_root, scip)?;
        DriftHelpers::drift(workspace_root, &names, &graph)
    }

    /// Blocking: the public API of every component, from the SCIP index (`connor api`).
    pub fn api_surface(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<ApiBaseline, BackendError> {
        let folders = Self::folder_names(workspace_root)?;
        let names: Vec<&str> = folders.iter().map(String::as_str).collect();
        let graph = DependencyHelpers::load_scip(workspace_root, scip)?;
        Ok(ApiHelpers::surface(workspace_root, &graph, &names))
    }

    /// Blocking: each component that other components use, with the item names they use
    /// today: a first `expose` list (`connor api expose`).
    pub fn expose_proposal(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<std::collections::BTreeMap<String, Vec<String>>, BackendError> {
        let folders = Self::folder_names(workspace_root)?;
        let names: Vec<&str> = folders.iter().map(String::as_str).collect();
        let graph = DependencyHelpers::load_scip(workspace_root, scip)?;
        Ok(ExposeHelpers::proposal(&names, &graph))
    }

    /// Each component folder and its declared `uses` (from `.connor.md`, else `.connor.jsonc`
    /// `declaredDeps`). No indexers; cheap enough to run on an old checkout.
    pub fn declared(workspace_root: &Path) -> Result<Vec<(String, Vec<String>)>, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        Ok(loaded
            .components
            .iter()
            .map(|c| {
                let uses = c
                    .intent()
                    .map(|i| i.uses.into_iter().map(|d| d.folder).collect())
                    .unwrap_or_default();
                (c.folder.clone(), uses)
            })
            .collect())
    }

    /// Blocking: walks the repo and parses every `.connor.md` (no indexers).
    pub fn specs(workspace_root: &Path) -> Result<SpecSet, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        let invalid = loaded
            .diagnostics
            .iter()
            .filter(|d| d.code == Code::C0008)
            .count();
        Ok(SpecSet {
            specs: loaded
                .components
                .into_iter()
                .filter_map(|c| c.spec)
                .collect(),
            invalid,
        })
    }

    /// Blocking: walks the repo, reads every `.connor.jsonc` file, then runs the stages in
    /// order. The dependency stage runs `cargo metadata` and the SCIP indexers, so in
    /// [`CheckMode::FirstFailingStage`] a failing earlier stage skips them.
    /// Today's date comes from the system clock; [`CheckHelpers::run_with`] takes it as input.
    pub fn run(
        workspace_root: &Path,
        scip: &ScipIndex,
        mode: CheckMode,
    ) -> Result<CheckReport, BackendError> {
        let options = CheckOptions {
            mode,
            today: SpecDate::today(),
            evidence: EvidenceMode::Cached,
        };
        Self::run_with(workspace_root, scip, &options)
    }

    /// [`CheckHelpers::run`] with every input given.
    pub fn run_with(
        workspace_root: &Path,
        scip: &ScipIndex,
        options: &CheckOptions,
    ) -> Result<CheckReport, BackendError> {
        Self::run_preview(workspace_root, scip, options, None)
    }

    /// [`CheckHelpers::run_with`], reading `spec` instead of its component's `.connor.md`.
    pub fn run_preview(
        workspace_root: &Path,
        scip: &ScipIndex,
        options: &CheckOptions,
        spec: Option<&crate::spec::Spec>,
    ) -> Result<CheckReport, BackendError> {
        let specs = spec.map(std::slice::from_ref).unwrap_or_default();
        Self::run_specs(workspace_root, scip, options, specs)
    }

    /// [`CheckHelpers::run`], reading each of `specs` instead of its component's
    /// `.connor.md` (a dry run of `connor init --auto`). A spec of a folder that is not a
    /// component is ignored.
    pub fn run_overlay(
        workspace_root: &Path,
        scip: &ScipIndex,
        mode: CheckMode,
        specs: &[crate::spec::Spec],
    ) -> Result<CheckReport, BackendError> {
        let options = CheckOptions {
            mode,
            today: SpecDate::today(),
            evidence: EvidenceMode::Cached,
        };
        Self::run_specs(workspace_root, scip, &options, specs)
    }

    fn run_specs(
        workspace_root: &Path,
        scip: &ScipIndex,
        options: &CheckOptions,
        specs: &[crate::spec::Spec],
    ) -> Result<CheckReport, BackendError> {
        let CheckOptions { mode, today, .. } = options;
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        let mut raw = ComponentHelpers::missing_connor(&folders);
        raw.extend(ComponentHelpers::oversized(workspace_root, &folders));
        raw.extend(loaded.diagnostics);
        let mut components = loaded.components;
        for spec in specs {
            if let Some(c) = components.iter_mut().find(|c| c.folder == spec.component) {
                c.spec = Some(spec.clone());
            }
        }
        let input = StageInput {
            workspace_root,
            scip,
            components: &components,
            folders: components.iter().map(|c| c.folder.as_str()).collect(),
            coverage_baseline: CoverageHelpers::baseline(workspace_root)?,
        };
        let mut cache: Option<CodeFacts> = None;
        let mut reported = Vec::new();
        let mut stopped_at = None;
        let mut extras = StageExtras::new(&options.evidence);
        let mut coverage = Coverage::default();
        for stage in Stage::ALL {
            raw.extend(Self::stage_findings(
                &input,
                stage,
                &mut cache,
                &mut extras,
                &mut coverage,
            )?);
            let affected = cache
                .as_ref()
                .map(|facts| UnindexedHelpers::components(&facts.not_indexed))
                .unwrap_or_default();
            raw.retain(|d| !UnindexedHelpers::unverifiable(d, &affected));
            reported = Self::reported(&components, &raw, stage, today);
            reported.retain(|d| !UnindexedHelpers::unverifiable(d, &affected));
            if Self::stops(*mode, stage, &reported) {
                stopped_at = Some(stage);
                break;
            }
        }
        reported.sort();
        let cycles = Self::reported_cycles(cache.as_ref(), &reported);
        let mut claims = ClaimHelpers::build(&ClaimsInput {
            components: &components,
            raw: &raw,
            edges: cache.as_ref().map(|facts| facts.edges.as_slice()),
            stopped_at,
            witnesses: &extras.witnesses,
            today,
        });
        StatementClaims::apply(&mut claims, &extras.evidence);
        ClaimHelpers::mark_declared(&mut claims, &extras.declared);
        let not_indexed = cache
            .as_ref()
            .map(|facts| facts.not_indexed.clone())
            .unwrap_or_default();
        UnindexedHelpers::mark_claims(&mut claims, &not_indexed);
        let exceptions = ClaimHelpers::exceptions(&components, &raw, today);
        let fingerprint = cache
            .as_ref()
            .map_or(String::new(), |facts| facts.graph.fingerprint.clone());
        let snapshot = ClaimHelpers::snapshot(workspace_root, &components, &fingerprint);
        Ok(CheckReport {
            components,
            diagnostics: reported,
            stopped_at,
            cycles,
            claims,
            exceptions,
            snapshot,
            coverage,
            index: cache
                .map(|facts| facts.graph.index.clone())
                .unwrap_or_default(),
            not_indexed,
        })
    }

    /// The gaps of the required coverage rules in `report`, as the content of
    /// [`COVERAGE_FILE`] (`connor check --update-coverage`).
    pub fn coverage_snapshot(report: &CheckReport) -> Baseline {
        CoverageHelpers::snapshot(&report.coverage)
    }

    /// Blocking: each component's current code facts (dependencies, top-level public
    /// items, manifest packages) and their fingerprint, by folder. Runs the indexers.
    pub fn component_facts(
        workspace_root: &Path,
        scip: &ScipIndex,
    ) -> Result<std::collections::BTreeMap<String, ComponentFacts>, BackendError> {
        let folders = Self::folder_names(workspace_root)?;
        let names: Vec<&str> = folders.iter().map(String::as_str).collect();
        let graph = DependencyHelpers::load_scip(workspace_root, scip)?;
        let edges = DependencyHelpers::collect(workspace_root, &graph, &names)?;
        Ok(ReviewHelpers::facts(&FactsInput {
            workspace_root,
            folders: &names,
            graph: &graph,
            edges: &edges,
        }))
    }

    /// What changed from a stored approval (`factsHash`, `facts`) to `now`, e.g. "1 new
    /// dependency (`b`)". Empty when the fingerprints match.
    pub fn review_changes(
        stored_hash: &str,
        stored: Option<&crate::scope::ApprovedFacts>,
        now: &ComponentFacts,
    ) -> String {
        if stored_hash == now.fingerprint {
            return String::new();
        }
        ReviewHelpers::changes(stored_hash, stored, now)
    }

    /// Blocking: the owner's approval. For each of `components` (every component when
    /// empty), stores the current facts fingerprint and facts list in `.connor.jsonc` and
    /// sets `status: approved`. Never called for an agent.
    pub fn approve(
        workspace_root: &Path,
        scip: &ScipIndex,
        components: &[String],
    ) -> Result<Vec<Approval>, BackendError> {
        let current = Self::component_facts(workspace_root, scip)?;
        let targets: Vec<String> = if components.is_empty() {
            current.keys().cloned().collect()
        } else {
            components
                .iter()
                .map(|c| crate::scope::ScopeHelpers::normalize_rel_folder(c))
                .collect()
        };
        // Every name is checked before anything is written.
        let found = targets
            .into_iter()
            .map(|folder| match current.get(&folder) {
                Some(now) => Ok((folder, now)),
                None => Err(BackendError::NotFound {
                    item: format!("component '{folder}' (no `.connor.jsonc` there)"),
                }),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        for (folder, now) in found {
            let lock = crate::scope::ConnorMetaLock::acquire(workspace_root, &folder)?;
            let existing = lock.read()?.unwrap_or_default();
            let changes = existing
                .facts_hash
                .as_deref()
                .map(|stored| Self::review_changes(stored, existing.facts.as_ref(), now));
            lock.save(&crate::scope::ConnorFolderMeta {
                status: Some(crate::scope::ComponentStatus::Approved),
                facts_hash: Some(now.fingerprint.clone()),
                facts: Some(now.facts.clone()),
                ..existing
            })?;
            out.push(Approval {
                folder,
                fingerprint: now.fingerprint.clone(),
                changes,
            });
        }
        Ok(out)
    }

    /// Valid allows that end at most `days` days after `today` (`connor check -v`).
    pub fn expiring_allows(components: &[Component], today: &str, days: i64) -> Vec<ExpiringAllow> {
        AllowHelpers::expiring(components, today, days)
    }

    /// One line with the verdict counts of a claims list.
    pub fn claims_summary(claims: &[Claim]) -> String {
        ClaimHelpers::summary(claims)
    }

    /// True when a reference from component `from` to component `to` is a dependency:
    /// not inside one component and not from a parent into its own descendant.
    pub fn counts_as_dependency(from: &str, to: &str) -> bool {
        DependencyHelpers::counts(from, to)
    }

    /// What a report over the current state would be computed from (HEAD, uncommitted
    /// changes, specs and index keys). Does not run the indexers.
    pub fn snapshot(workspace_root: &Path, index_fingerprint: &str) -> Snapshot {
        let components = ComponentHelpers::scan(workspace_root)
            .and_then(|folders| ComponentHelpers::load(workspace_root, &folders))
            .map(|loaded| loaded.components)
            .unwrap_or_default();
        ClaimHelpers::snapshot(workspace_root, &components, index_fingerprint)
    }

    /// Raw findings (before `allow`) that `stage` adds. Stage 1 findings come from loading
    /// the components, so it adds none here. The dependency (`expose`) and flow stages also
    /// fill the witnesses; the intent and flow stages fill the coverage.
    fn stage_findings(
        input: &StageInput<'_>,
        stage: Stage,
        cache: &mut Option<CodeFacts>,
        extras: &mut StageExtras,
        coverage: &mut Coverage,
    ) -> Result<Vec<Diagnostic>, BackendError> {
        Ok(match stage {
            Stage::Metadata => Vec::new(),
            Stage::Intent => {
                let mut out = DependencyHelpers::targets(input.components);
                out.extend(PackageHelpers::targets(input.components));
                out.extend(HoldsHelpers::without_evidence(input.components));
                out.extend(ConsistencyHelpers::check(input.components));
                let mut rules = CoverageHelpers::components(input.components);
                out.extend(CoverageHelpers::findings(
                    &mut rules,
                    &input.coverage_baseline,
                ));
                coverage.rules.extend(rules);
                out
            }
            Stage::Dependencies => {
                let facts = Self::code_facts(input, cache)?;
                let mut out = DependencyHelpers::check(input.components, &facts.edges);
                out.extend(DriftHelpers::check(
                    input.workspace_root,
                    input.components,
                    &input.folders,
                    &facts.graph,
                )?);
                out.extend(CycleHelpers::findings(&facts.cycles));
                out.extend(TransitiveHelpers::check(input.components, &facts.edges));
                out.extend(LayerHelpers::check(input.components, &facts.edges));
                let expose = ExposeHelpers::check(input.components, &input.folders, &facts.graph);
                out.extend(expose.findings);
                extras.witnesses.extend(expose.witnesses);
                extras.declared.extend(expose.declared);
                out.extend(PackageHelpers::check(&PackageCheck {
                    workspace_root: input.workspace_root,
                    components: input.components,
                    folders: &input.folders,
                    graph: &facts.graph,
                    calls: &facts.calls,
                }));
                let current = ReviewHelpers::facts(&FactsInput {
                    workspace_root: input.workspace_root,
                    folders: &input.folders,
                    graph: &facts.graph,
                    edges: &facts.edges,
                });
                out.extend(ReviewHelpers::check(input.components, &current));
                out.extend(ForbidHelpers::check(&ForbidCheck {
                    workspace_root: input.workspace_root,
                    components: input.components,
                    folders: &input.folders,
                    graph: &facts.graph,
                }));
                out
            }
            Stage::Flows => {
                let facts = Self::code_facts(input, cache)?;
                let mut flows = FlowHelpers::check(input.components, &input.folders, &facts.graph);
                let mut entries = [CoverageHelpers::entries(
                    input.components,
                    &EntryInput {
                        workspace_root: input.workspace_root,
                        folders: &input.folders,
                        graph: &facts.graph,
                        flows: &flows,
                    },
                )];
                let gaps = CoverageHelpers::findings(&mut entries, &input.coverage_baseline);
                coverage.rules.splice(0..0, entries);
                extras.witnesses.extend(flows.witnesses);
                extras.declared.extend(std::mem::take(&mut flows.declared));
                let mut out = flows.findings;
                out.extend(gaps);
                let code = MachineCheck {
                    workspace_root: input.workspace_root,
                    components: input.components,
                    folders: &input.folders,
                    graph: &facts.graph,
                };
                out.extend(MachineHelpers::check(&code));
                out.extend(HoldsHelpers::check(&code, &facts.edges, extras));
                let guards = callgraph::GuardHelpers::check(
                    input.components,
                    &input.folders,
                    &facts.graph,
                    facts
                        .calls
                        .get_or_init(|| callgraph::FnGraph::new(&facts.graph)),
                );
                out.extend(guards.findings);
                extras.witnesses.extend(guards.witnesses);
                out
            }
        })
    }

    /// The SCIP graph and real edges, loaded on first use.
    fn code_facts<'a>(
        input: &StageInput<'_>,
        cache: &'a mut Option<CodeFacts>,
    ) -> Result<&'a CodeFacts, BackendError> {
        if let Some(facts) = cache.take() {
            return Ok(cache.insert(facts));
        }
        let graph = DependencyHelpers::load_scip_partial(input.workspace_root, input.scip)?;
        let edges = DependencyHelpers::collect(input.workspace_root, &graph, &input.folders)?;
        let cycles = if CycleHelpers::enabled(input.components) {
            CycleHelpers::find(&edges)
        } else {
            Vec::new()
        };
        let not_indexed = UnindexedHelpers::of(&graph, &input.folders);
        Ok(cache.insert(CodeFacts {
            graph,
            edges,
            cycles,
            not_indexed,
            calls: std::cell::OnceCell::new(),
        }))
    }

    /// The cycles that still have a C0015 finding after `allow`.
    fn reported_cycles(cache: Option<&CodeFacts>, reported: &[Diagnostic]) -> Vec<Cycle> {
        let Some(facts) = cache else {
            return Vec::new();
        };
        facts
            .cycles
            .iter()
            .filter(|c| {
                reported
                    .iter()
                    .any(|d| d.code == Code::C0015 && d.target.as_deref() == Some(c.id.as_str()))
            })
            .cloned()
            .collect()
    }

    /// Findings after `allow`, from the stages up to `stage`. An `allow` for a later
    /// stage's code is not yet known to be unused, so its C0007 waits for that stage.
    fn reported(
        components: &[Component],
        raw: &[Diagnostic],
        stage: Stage,
        today: &str,
    ) -> Vec<Diagnostic> {
        AllowHelpers::apply(components, raw.to_vec(), today)
            .into_iter()
            .filter(|d| d.stage <= stage)
            .collect()
    }

    /// True when the run stops after `stage`: only in first-failing mode, when the stage
    /// has findings and a later stage exists.
    fn stops(mode: CheckMode, stage: Stage, reported: &[Diagnostic]) -> bool {
        mode == CheckMode::FirstFailingStage
            && reported.iter().any(|d| !d.code.is_warning())
            && Stage::ALL.last() != Some(&stage)
    }
}

/// What every stage reads.
struct StageInput<'a> {
    workspace_root: &'a Path,
    scip: &'a ScipIndex,
    components: &'a [Component],
    folders: Vec<&'a str>,
    /// The gaps [`COVERAGE_FILE`] records: not findings.
    coverage_baseline: Baseline,
}

/// The expensive facts from code, shared by the dependency and flow stages.
struct CodeFacts {
    graph: std::sync::Arc<crate::scip::ScipGraph>,
    edges: Vec<deps::Edge>,
    /// Empty when the root spec says `acyclic off`.
    cycles: Vec<Cycle>,
    /// Indexes whose indexer is not installed, and the components they cover.
    not_indexed: Vec<NotIndexed>,
    /// The non-test call graph, built on first use (transitive effects, guards).
    calls: std::cell::OnceCell<callgraph::FnGraph>,
}

#[cfg(test)]
mod rust_index_test;

#[cfg(test)]
mod tests {

    use super::*;

    const VALID: &str = "// meta\n{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

    fn fixture(files: &[(&str, &str)]) -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("check-test");
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    fn run(dir: &Path) -> CheckReport {
        CheckHelpers::run(dir, &ScipIndex::new(), CheckMode::AllStages).unwrap()
    }

    fn codes(report: &CheckReport) -> Vec<(Code, &str, Option<usize>)> {
        report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.file.as_str(), d.line))
            .collect()
    }

    #[test]
    fn clean_repo_has_no_findings() {
        let dir = fixture(&[
            (".connor.jsonc", VALID),
            ("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n"),
            ("crates/a/.connor.jsonc", VALID),
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("crates/a/src/lib.rs", "pub fn a() {}\n"),
        ]);
        let report = run(&dir);
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        let folders: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        assert_eq!(folders, [".", "crates/a"]);
        assert!(report.components.iter().all(|c| c.meta.is_some()));
    }

    #[test]
    fn source_folder_without_connor_is_c0001() {
        let dir = fixture(&[
            (".connor.jsonc", r#"{ "title": "R", "oneLiner": "O" }"#),
            ("pkg/.connor.jsonc", r#"{ "title": "P", "oneLiner": "O" }"#),
            ("pkg/Cargo.toml", "[package]\n"),
            ("pkg/src/lib.rs", ""),
            ("pkg/src/tests/a.rs", ""),
            ("pkg/src/net/b.rs", ""),
            ("pkg/fixtures/deep/c.ts", ""),
            ("docs/readme.md", ""),
        ]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0001, "pkg/src/net/b.rs", None)]);
    }

    #[test]
    fn oversized_component_warns_and_passes() {
        let big = "x\n".repeat(10_001);
        let dir = fixture(&[
            (".connor.jsonc", r#"{ "title": "R", "oneLiner": "O" }"#),
            ("big.rs", big.as_str()),
            ("big_test.rs", big.as_str()),
        ]);
        let report = run(&dir);
        // The test file is not counted, neither for the component nor as one big file.
        assert_eq!(
            codes(&report),
            [
                (Code::C0014, ".connor.jsonc", None),
                (Code::C0014, "big.rs", None)
            ]
        );
        assert!(
            report.diagnostics[0]
                .message
                .contains("1 source files and 10001 lines")
        );
        assert!(!report.failed());
        let layout = CheckHelpers::layout(&dir).unwrap();
        assert_eq!(layout.oversized, ["."]);
    }

    #[test]
    fn file_over_1500_lines_warns_and_passes() {
        let dir = fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            ("web/.connor.jsonc", SPEC_ROOT),
            ("web/big.ts", &"x\n".repeat(1_501)),
            ("web/ok.ts", &"x\n".repeat(1_500)),
            ("web/big.test.ts", &"x\n".repeat(2_000)),
            ("web/style.css", &"x\n".repeat(2_000)),
        ]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0014, "web/big.ts", None)]);
        let finding = &report.diagnostics[0];
        assert_eq!(
            finding.message,
            "file `web/big.ts` has 1501 lines (limit: 1500 lines)"
        );
        assert_eq!(finding.component.as_deref(), Some("web"));
        assert!(!report.failed());
        assert!(CheckHelpers::layout(&dir).unwrap().oversized.is_empty());
    }

    #[test]
    fn rust_file_counts_lines_before_cfg_test() {
        let code = "x\n".repeat(1_400);
        let tests = "y\n".repeat(500);
        let dir = fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            (
                "lib.rs",
                &format!("{code}#[cfg(test)]\nmod tests {{\n{tests}}}\n"),
            ),
            ("big.rs", &format!("{}#[cfg(test)]\n", "x\n".repeat(1_501))),
        ]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0014, "big.rs", None)]);
    }

    #[test]
    fn allow_silences_one_big_file() {
        let big = "x\n".repeat(1_501);
        let dir = fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            ("web/.connor.jsonc", SPEC_ROOT),
            (
                "web/.connor.md",
                &md("component web\nallow C0014 web/a.ts reason \"generated\"\n"),
            ),
            ("web/a.ts", &big),
            ("web/b.ts", &big),
        ]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0014, "web/b.ts", None)]);
    }

    #[test]
    fn manifest_without_connor_is_c0001() {
        let dir = fixture(&[
            (".connor.jsonc", VALID),
            ("crates/b/Cargo.toml", "[package]\n"),
            ("web/package.json", "{}"),
        ]);
        let report = run(&dir);
        assert_eq!(
            codes(&report),
            [
                (Code::C0001, "crates/b/Cargo.toml", None),
                (Code::C0001, "web/package.json", None),
            ]
        );
    }

    #[test]
    fn only_connor_jsonc_marks_a_component() {
        // The old name `.connor` is not read: the folder stays uncovered.
        let dir = fixture(&[
            (".connor.jsonc", VALID),
            ("old/.connor", VALID),
            ("old/Cargo.toml", "[package]\n"),
        ]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0001, "old/Cargo.toml", None)]);
        let folders: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        assert_eq!(folders, ["."]);
        assert_eq!(
            report.diagnostics[0].help.as_deref(),
            Some("add `old/.connor.jsonc` with `title` (and `purpose` in `.connor.md`)")
        );
    }

    #[test]
    fn skipped_and_ignored_folders_are_not_checked() {
        let dir = fixture(&[
            (".connor.jsonc", VALID),
            (".gitignore", "/generated\n"),
            ("generated/Cargo.toml", "[package]\n"),
            ("target/debug/Cargo.toml", "[package]\n"),
            ("web/node_modules/x/package.json", "{}"),
            (".hidden/Cargo.toml", "[package]\n"),
        ]);
        let report = run(&dir);
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn invalid_jsonc_is_c0002_with_line() {
        let dir = fixture(&[(
            ".connor.jsonc",
            "{\n  \"title\": \"T\",\n  \"oneLiner\": ,\n}\n",
        )]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0002, ".connor.jsonc", Some(3))]);
        assert!(report.components[0].meta.is_none());
    }

    #[test]
    fn wrong_field_type_is_c0002() {
        let dir = fixture(&[(".connor.jsonc", "{ \"title\": 5, \"oneLiner\": \"O\" }")]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0002, ".connor.jsonc", None)]);
    }

    #[test]
    fn missing_or_blank_fields_are_c0002() {
        let dir = fixture(&[
            (".connor.jsonc", "{ \"title\": \"  \" }"),
            ("empty/.connor.jsonc", "// only a comment\n"),
        ]);
        let report = run(&dir);
        let messages: Vec<(&str, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.file.as_str(), d.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            [
                (".connor.jsonc", "missing required field `oneLiner`"),
                (".connor.jsonc", "missing required field `title`"),
                ("empty/.connor.jsonc", "missing required field `oneLiner`"),
                ("empty/.connor.jsonc", "missing required field `title`"),
            ]
        );
    }

    #[test]
    fn output_is_deterministic() {
        let files = [
            (".connor.jsonc", "{}"),
            ("z/Cargo.toml", "[package]\n"),
            ("a/package.json", "{}"),
            ("m/.connor.jsonc", "{"),
        ];
        let first = run(&fixture(&files)).diagnostics;
        let second = run(&fixture(&files)).diagnostics;
        assert_eq!(first, second);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(first, sorted);
    }

    fn workspace(a_deps: &str) -> crate::scope::TestRepo {
        let a_connor =
            format!("{{ \"title\": \"A\", \"oneLiner\": \"O\", \"declaredDeps\": [{a_deps}] }}");
        fixture(&[
            (".connor.jsonc", VALID),
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
            ),
            ("a/.connor.jsonc", &a_connor),
            (
                "a/Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
            ),
            ("a/src/lib.rs", "pub fn run() -> u8 {\n    b::hello()\n}\n"),
            ("b/.connor.jsonc", VALID),
            (
                "b/Cargo.toml",
                "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("b/src/lib.rs", "pub fn hello() -> u8 {\n    1\n}\n"),
        ])
    }

    fn rust_analyzer_available() -> bool {
        std::process::Command::new("rust-analyzer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn real_index_reports_undeclared_call() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let report = run(&workspace(""));
        assert_eq!(codes(&report), [(Code::C0004, "a/src/lib.rs", Some(2))]);
        assert_eq!(
            report.diagnostics[0].message,
            "undeclared dependency: `a` uses `b` (calls `hello()`)"
        );
    }

    #[test]
    fn real_index_accepts_declared_call() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let report = run(&workspace("\"b\""));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn allow_in_connor_suppresses_and_stale_allow_is_reported() {
        let root = r#"{
  "title": "T",
  "oneLiner": "O",
  "allow": [
    { "code": "C0001", "target": "vendor/x", "reason": "vendored crate" },
    { "code": "C0001", "target": "gone", "reason": "old" }
  ]
}"#;
        let dir = fixture(&[(".connor.jsonc", root), ("vendor/x/Cargo.toml", "")]);
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0007, ".connor.jsonc", None)]);
        assert_eq!(
            report.diagnostics[0].message,
            "`allow` for `C0001` `gone` matches no finding"
        );
    }

    #[test]
    fn invalid_hooks_are_c0002() {
        let dir = fixture(&[
            (
                ".connor.jsonc",
                r#"{ "title": "T", "oneLiner": "O", "hooks": [ { "event": "turn_end", "command": [] } ], "checks": [ { "command": ["cargo", "test"] }, { "command": [" "] } ] }"#,
            ),
            (
                "a/.connor.jsonc",
                r#"{ "title": "T", "oneLiner": "O", "hooks": [ { "event": "on_save", "command": ["x"] } ] }"#,
            ),
        ]);
        let report = run(&dir);
        let messages: Vec<(&str, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.file.as_str(), d.message.as_str()))
            .collect();
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert_eq!(
            messages[0],
            (".connor.jsonc", "check 2 has an empty `command`")
        );
        assert_eq!(
            messages[1],
            (".connor.jsonc", "hook 1 has an empty `command`")
        );
        assert!(
            messages[2].1.contains("unknown variant `on_save`"),
            "{messages:?}"
        );
    }

    const SPEC_ROOT: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";

    /// A `.connor.md` with two prose lines before the block: DSL line `n` is file line `n + 3`.
    fn md(dsl: &str) -> String {
        format!("# T\n\n```connor\n{dsl}```\n")
    }

    #[test]
    fn spec_errors_are_c0008_with_lines() {
        let dir = fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            (".connor.md", &md("component .\nuses nope/../x\nflwo f\n")),
            ("orphan/.connor.md", &md("component orphan\n")),
            ("none/.connor.jsonc", SPEC_ROOT),
            ("none/.connor.md", "# None\n\ncomponent none\n"),
            ("two/.connor.jsonc", SPEC_ROOT),
            (
                "two/.connor.md",
                "```connor\ncomponent two\n```\n\n```connor\n```\n",
            ),
        ]);
        let report = run(&dir);
        assert_eq!(
            codes(&report),
            [
                (Code::C0008, ".connor.md", Some(5)),
                (Code::C0008, ".connor.md", Some(6)),
                (Code::C0008, "none/.connor.md", Some(1)),
                (Code::C0008, "orphan/.connor.md", None),
                (Code::C0008, "two/.connor.md", Some(5)),
            ]
        );
        let message = |file: &str| {
            report
                .diagnostics
                .iter()
                .find(|d| d.file == file)
                .map(|d| d.message.clone())
                .unwrap_or_default()
        };
        assert!(message("none/.connor.md").starts_with("no ```connor block"));
        assert!(message("two/.connor.md").starts_with("only one ```connor block"));
    }

    #[test]
    fn purpose_is_the_summary_source_and_a_different_one_liner_is_c0026() {
        let dir = fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            ("a/.connor.jsonc", "{ \"title\": \"A\" }"),
            ("a/.connor.md", &md("component a\npurpose \"the a\"\n")),
            (
                "b/.connor.jsonc",
                "{ \"title\": \"B\", \"oneLiner\": \"old\" }",
            ),
            ("b/.connor.md", &md("component b\npurpose \"new\"\n")),
            (
                "c/.connor.jsonc",
                "{ \"title\": \"C\", \"oneLiner\": \"same\" }",
            ),
            ("c/.connor.md", &md("component c\npurpose \"same\"\n")),
            ("d/.connor.jsonc", "{ \"title\": \"D\" }"),
            ("d/.connor.md", &md("component d\n")),
        ]);
        let report = run(&dir);
        assert_eq!(
            codes(&report),
            [
                (Code::C0026, "b/.connor.jsonc", None),
                (Code::C0002, "d/.connor.jsonc", None),
            ],
            "{:?}",
            report.diagnostics
        );
        assert!(
            report.diagnostics[0]
                .message
                .contains("\"old\" against \"new\"")
        );
        let summary = |folder: &str| {
            report
                .components
                .iter()
                .find(|c| c.folder == folder)
                .and_then(Component::summary)
        };
        assert_eq!(summary("a").as_deref(), Some("the a"));
        assert_eq!(summary("b").as_deref(), Some("new"));
        assert_eq!(summary("d"), None);
    }

    #[test]
    fn deps_in_both_files_are_c0009() {
        let dir = fixture(&[
            (
                ".connor.jsonc",
                "{ \"title\": \"T\", \"oneLiner\": \"O\", \"declaredDeps\": [\"a\"] }",
            ),
            (".connor.md", &md("component .\n")),
        ]);
        assert_eq!(codes(&run(&dir)), [(Code::C0009, ".connor.jsonc", None)]);
    }

    #[test]
    fn spec_uses_and_allow_report_spec_lines() {
        let dir = fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            ("a/.connor.jsonc", SPEC_ROOT),
            (
                "a/.connor.md",
                &md(
                    "component a\nuses missing\nallow C0004 b reason \"later\"\nallow C9999 b reason \"x\"\n",
                ),
            ),
        ]);
        let report = run(&dir);
        assert_eq!(
            codes(&report),
            [
                (Code::C0003, "a/.connor.md", Some(5)),
                (Code::C0007, "a/.connor.md", Some(6)),
                (Code::C0006, "a/.connor.md", Some(7)),
            ]
        );
        assert_eq!(
            report.diagnostics[0].message,
            "`uses` entry `missing` is not a component (no `.connor.jsonc` file)"
        );
    }

    #[test]
    fn real_index_never_dependency_is_c0010() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace("");
        std::fs::write(dir.join("a/.connor.md"), md("component a\nnever b\n")).unwrap();
        // `a` must not carry declaredDeps when it has a spec.
        std::fs::write(
            dir.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
        )
        .unwrap();
        let report = run(&dir);
        assert_eq!(codes(&report), [(Code::C0010, "a/src/lib.rs", Some(2))]);
        assert!(
            report.diagnostics[0]
                .message
                .contains("the spec says `never b`"),
            "{:?}",
            report.diagnostics
        );
    }

    #[test]
    fn real_index_checks_flow_steps() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace("");
        std::fs::write(
            dir.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
        )
        .unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            md("component a\nuses b\nflow greet\n  a.run -> b.hello\n  b.hello -> a.run\n  branch a.run -> b.missing\n  branch a.run -> nope\n"),
        )
        .unwrap();
        let report = run(&dir);
        assert_eq!(
            codes(&report),
            [
                (Code::C0011, "a/.connor.md", Some(8)),
                // `b` does not list `a` in `uses`: the spec contradicts itself (stage 2).
                (Code::C0037, "a/.connor.md", Some(8)),
                (Code::C0012, "a/.connor.md", Some(9)),
                (Code::C0012, "a/.connor.md", Some(10)),
            ],
            "{:?}",
            report.diagnostics
        );
        assert_eq!(
            report.diagnostics[0].message,
            "flow `greet` step `b.hello -> a.run` has no code behind it"
        );
        assert!(
            report.diagnostics[2]
                .message
                .ends_with("unknown symbol `missing` in `b`")
        );
        assert!(
            report.diagnostics[3]
                .message
                .ends_with("`nope` is not a component")
        );
    }

    /// `a` depends on `b` in Cargo. `a/src/lib.rs` holds the code the fixtures check.
    fn flow_workspace(a_lib: &str, flow: &str) -> crate::scope::TestRepo {
        let dir = workspace("");
        std::fs::write(dir.join("a/.connor.jsonc"), SPEC_ROOT).unwrap();
        std::fs::write(dir.join("a/src/lib.rs"), a_lib).unwrap();
        std::fs::write(
            dir.join("b/src/lib.rs"),
            "pub struct Config;\npub const LIMIT: u8 = 1;\npub fn hello() -> u8 {\n    1\n}\npub fn other() -> u8 {\n    2\n}\npub trait Greet {\n    fn greet(&self);\n}\npub struct Real;\nimpl Greet for Real {\n    fn greet(&self) {}\n}\n#[cfg(test)]\nmod tests {\n    pub fn helper() {}\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            md(&format!("component a\nuses b\n{flow}")),
        )
        .unwrap();
        dir
    }

    /// One real `b` call so `uses b` stays used, plus the fixture's own functions.
    const FLOW_BASE: &str = "pub fn run() -> u8 {\n    b::hello()\n}\n";

    fn flow_codes(a_lib: &str, flow: &str) -> Vec<(Code, Option<usize>, String)> {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return Vec::new();
        }
        let report = run(&flow_workspace(a_lib, flow));
        report
            .diagnostics
            .into_iter()
            .map(|d| (d.code, d.line, d.message))
            .collect()
    }

    #[test]
    fn real_index_report_has_one_verdict_per_claim() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let report = run(&flow_workspace(
            FLOW_BASE,
            "flow f\n  a.run -> b.hello\n  b.hello -> a.run\n",
        ));
        let verdict = |label: &str| {
            report
                .claims
                .iter()
                .find(|c| c.label == label)
                .map(|c| c.verdict.clone())
        };
        assert_eq!(
            verdict("uses b"),
            Some(Verdict::Proven),
            "{:?}",
            report.claims
        );
        assert_eq!(verdict("f: a.run -> b.hello"), Some(Verdict::Proven));
        assert_eq!(verdict("f: b.hello -> a.run"), Some(Verdict::Open));
        assert!(!report.snapshot.index.is_empty());
        assert!(!report.snapshot.id.is_empty());
    }

    #[test]
    fn real_index_effects_and_packages_read_external_references() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = flow_workspace(
            "pub fn run() -> u8 {\n    b::hello()\n}\npub fn exists() -> bool {\n    std::fs::metadata(\"x\").is_ok()\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        let _ = std::process::id();\n    }\n}\n",
            "effects none\nnever crate:std::fs, crate:std::process\n",
        );
        std::fs::write(
            dir.join(".connor.md"),
            md("component .\neffect fs = crate:std::fs\n"),
        )
        .unwrap();
        let report = run(&dir);
        let found: Vec<(Code, Option<&str>, Option<usize>)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.target.as_deref(), d.line))
            .collect();
        assert_eq!(
            found,
            [
                (Code::C0023, Some("effect:fs"), Some(6)),
                (Code::C0021, Some("crate:std::fs"), Some(7)),
            ],
            "test code does not count: {:?}",
            report.diagnostics
        );
        assert!(report.diagnostics[0].message.contains("a/src/lib.rs:5"));
    }

    #[test]
    fn real_index_reach_steps_follow_call_chains_and_keep_the_witness() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let lib = format!(
            "{FLOW_BASE}pub fn top() -> u8 {{\n    mid()\n}}\nfn mid() -> u8 {{\n    run()\n}}\n"
        );
        let report = run(&flow_workspace(
            &lib,
            "flow f\n  a.top ~> b.hello\n  branch a.top -> a.mid\n",
        ));
        let claim = |label: &str| report.claims.iter().find(|c| c.label == label).unwrap();
        let reach = claim("f: a.top ~> b.hello");
        assert_eq!(reach.verdict, Verdict::Proven, "{:?}", report.diagnostics);
        let hops: Vec<(Option<&str>, &str)> = reach
            .witness
            .iter()
            .map(|h| (h.from_name.as_deref(), h.to_name.as_str()))
            .collect();
        assert_eq!(
            hops,
            [
                (Some("top"), "mid"),
                (Some("mid"), "run"),
                (Some("run"), "hello")
            ]
        );
        assert_eq!(reach.witness[0].file, "a/src/lib.rs");
        assert_eq!(reach.witness[0].line, 5);
        assert_eq!(reach.witness[2].to_folder.as_deref(), Some("b"));
        let direct = claim("f: a.top -> a.mid");
        assert_eq!(
            direct.witness.len(),
            1,
            "a direct step has a one-hop witness"
        );

        let found = flow_codes(
            &lib,
            "flow f\n  a.top ~> b.hello within 2\n  b.hello -> b.other\n",
        );
        let codes: Vec<(Code, Option<usize>)> = found.iter().map(|f| (f.0, f.1)).collect();
        assert_eq!(
            codes,
            [(Code::C0011, Some(7)), (Code::C0011, Some(8))],
            "{found:?}"
        );
        assert!(found[0].2.contains("no chain of at most 2 calls"));
        let found = flow_codes(&lib, "flow f\n  a.top -> b.hello\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0011);
        let found = flow_codes(&lib, "flow f\n  a.top ~> b.Config\n");
        assert_eq!(found[0].0, Code::C0018, "{found:?}");
    }

    #[test]
    fn real_index_unconnected_steps_are_c0018() {
        let lib = format!("{FLOW_BASE}pub fn two() -> u8 {{\n    b::other()\n}}\n");
        let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  a.two -> b.other\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0018);
        assert_eq!(found[0].1, Some(8));
        assert!(found[0].2.contains("does not continue from `b.hello`"));
    }

    #[test]
    fn real_index_a_type_mention_is_not_a_call() {
        let lib = format!("{FLOW_BASE}pub fn mentions() -> Option<b::Config> {{\n    None\n}}\n");
        let found = flow_codes(&lib, "flow f\n  a.mentions -> b.Config\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0018);
        assert!(found[0].2.contains("not a function"), "{found:?}");
        // The `=>` arrow states what the code does.
        assert_eq!(flow_codes(&lib, "flow f\n  a.mentions => b.Config\n"), []);
    }

    #[test]
    fn real_index_bare_ambiguous_and_unqualified_names_are_c0012() {
        let lib = format!(
            "{FLOW_BASE}pub mod x {{\n    pub fn helper() -> u8 {{\n        b::hello()\n    }}\n}}\npub mod y {{\n    pub fn helper() -> u8 {{\n        0\n    }}\n}}\npub struct Run;\nimpl Run {{\n    pub fn go(&self) -> u8 {{\n        b::hello()\n    }}\n}}\n"
        );
        // Two `helper`s: only `x::helper` calls `b`, and the old bare match would pass.
        let found = flow_codes(&lib, "flow f\n  a.helper -> b.hello\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0012);
        assert!(
            found[0].2.contains("ambiguous symbol `helper`"),
            "{found:?}"
        );
        assert_eq!(flow_codes(&lib, "flow f\n  a.x::helper -> b.hello\n"), []);
        let found = flow_codes(&lib, "flow f\n  a.y::helper -> b.hello\n");
        assert_eq!(found[0].0, Code::C0011);
        // A method needs its type.
        let found = flow_codes(&lib, "flow f\n  a.go -> b.hello\n");
        assert_eq!(found[0].0, Code::C0012);
        assert!(found[0].2.contains("write `Run::go`"), "{found:?}");
        assert_eq!(flow_codes(&lib, "flow f\n  a.Run::go -> b.hello\n"), []);
    }

    #[test]
    fn real_index_a_cargo_line_does_not_close_a_step() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        // `a` has the Cargo dependency on `b` and no reference to it.
        let dir = flow_workspace("pub fn run() {}\n", "flow f\n  a -> b\n");
        std::fs::write(
            dir.join("a/.connor.md"),
            md("component a\nuses b\nallow C0005 b reason \"Cargo only here\"\nflow f\n  a -> b\n"),
        )
        .unwrap();
        let report = run(&dir);
        let c0011: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == Code::C0011)
            .collect();
        assert_eq!(c0011.len(), 1, "{:?}", report.diagnostics);
    }

    #[test]
    fn real_index_test_code_does_not_count() {
        let lib = format!(
            "{FLOW_BASE}#[cfg(test)]\nmod tests {{\n    #[test]\n    fn only_in_a_test() {{\n        b::other();\n    }}\n}}\n"
        );
        // A real call from a test function: the symbol is test code.
        let found = flow_codes(&lib, "flow f\n  a.only_in_a_test -> b.other\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0012, "{found:?}");
        assert!(
            found[0].2.contains("only defined in test code"),
            "{found:?}"
        );
        // A component-level step whose only call is in a test is open.
        let found = flow_codes(&lib, "flow f\n  a -> b.other\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0011, "{found:?}");
    }

    #[test]
    fn real_index_a_trait_call_binds_to_the_trait_method() {
        let lib = format!("{FLOW_BASE}pub fn dispatch(g: &dyn b::Greet) {{\n    g.greet();\n}}\n");
        assert_eq!(
            flow_codes(&lib, "flow f\n  a.dispatch -> b.Greet::greet\n"),
            []
        );
        // The implementation is not called directly: it is an open step, not a pass.
        let found = flow_codes(&lib, "flow f\n  a.dispatch -> b.Real::greet\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, Code::C0011, "{found:?}");
    }

    #[test]
    fn real_index_emits_binds_to_a_real_symbol() {
        let lib = format!(
            "{FLOW_BASE}pub fn build() -> b::Config {{\n    b::Config\n}}\npub fn use_it() -> u8 {{\n    build();\n    b::LIMIT\n}}\n"
        );
        // Bare word and unknown symbol.
        let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  emits report\n");
        assert_eq!(found[0].0, Code::C0012, "{found:?}");
        let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  emits b.Nope\n");
        assert_eq!(found[0].0, Code::C0012, "{found:?}");
        // A real symbol that no function of the flow refers to.
        let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  emits b.Config\n");
        assert_eq!(found[0].0, Code::C0011, "{found:?}");
        assert!(found[0].2.contains("no function of the flow"), "{found:?}");
        // Connected flow with a branch, a `=>` step and a bound `emits`.
        let found = flow_codes(
            &lib,
            "flow f\n  a.use_it -> a.build\n  a.build => b.Config\n  branch a.use_it => b.LIMIT\n  emits b.Config\n",
        );
        assert_eq!(found, []);
    }

    #[test]
    fn real_index_open_flow_step_can_be_allowed() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let dir = workspace("");
        std::fs::write(
            dir.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
        )
        .unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            md("component a\nuses b\nallow C0011 planned reason \"not built yet\"\nflow planned\n  a.run -> b.hello\n  b.hello -> a.run\n"),
        )
        .unwrap();
        // The allow's target is the flow name; it lives in the component that owns the spec.
        let report = run(&dir);
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    /// A stage 1 finding (C0001), a stage 2 finding (C0003), and an `allow` for a stage 3
    /// code that matches nothing (C0007 in stage 3).
    fn staged() -> crate::scope::TestRepo {
        fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            ("a/.connor.jsonc", SPEC_ROOT),
            (
                "a/.connor.md",
                &md("component a\nuses missing\nallow C0004 b reason \"later\"\n"),
            ),
            ("loose/package.json", "{}"),
        ])
    }

    fn first_failing(dir: &Path) -> Result<CheckReport, BackendError> {
        CheckHelpers::run(
            dir,
            &ScipIndex::without_indexers(),
            CheckMode::FirstFailingStage,
        )
    }

    #[test]
    fn first_failing_stage_stops_before_indexing() {
        let dir = staged();
        // No indexers: the run only succeeds because stage 3 never starts.
        let report = first_failing(&dir).unwrap();
        assert_eq!(codes(&report), [(Code::C0001, "loose/package.json", None)]);
        assert_eq!(report.stopped_at, Some(Stage::Metadata));
        assert_eq!(report.diagnostics[0].stage, Stage::Metadata);
        assert!(
            CheckHelpers::run(&dir, &ScipIndex::without_indexers(), CheckMode::AllStages).is_err()
        );
    }

    #[test]
    fn stage_two_waits_for_later_allows() {
        let dir = staged();
        std::fs::remove_dir_all(dir.join("loose")).unwrap();
        let report = first_failing(&dir).unwrap();
        // The C0004 allow is not reported as unused: stage 3 did not run.
        assert_eq!(codes(&report), [(Code::C0003, "a/.connor.md", Some(5))]);
        assert_eq!(report.stopped_at, Some(Stage::Intent));
    }

    #[test]
    fn all_stages_report_every_finding_with_its_stage() {
        let report = run(&staged());
        let found: Vec<(Code, Stage)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.stage))
            .collect();
        assert_eq!(
            found,
            [
                (Code::C0003, Stage::Intent),
                (Code::C0007, Stage::Dependencies),
                (Code::C0001, Stage::Metadata),
            ]
        );
        assert_eq!(report.stopped_at, None);
    }

    #[test]
    fn clean_stages_run_to_the_end() {
        let dir = fixture(&[(".connor.jsonc", SPEC_ROOT)]);
        let report =
            CheckHelpers::run(&dir, &ScipIndex::new(), CheckMode::FirstFailingStage).unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.stopped_at, None);
    }

    /// One crate with two module components; `a` reads a constant from `b`, so only
    /// SCIP (not `cargo metadata`) can see the dependency.
    fn const_workspace(a_spec: &str) -> crate::scope::TestRepo {
        fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
            ),
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/a/.connor.jsonc", SPEC_ROOT),
            ("src/a/.connor.md", &md(a_spec)),
            (
                "src/a/mod.rs",
                "pub fn name() -> &'static str {\n    crate::b::NAME\n}\n",
            ),
            ("src/b/.connor.jsonc", SPEC_ROOT),
            ("src/b/mod.rs", "pub const NAME: &str = \"b\";\n"),
        ])
    }

    /// `src/a` and `src/b` read a constant from each other.
    fn cyclic_workspace(root_spec: &str) -> crate::scope::TestRepo {
        fixture(&[
            (".connor.jsonc", SPEC_ROOT),
            (".connor.md", &md(root_spec)),
            (
                "Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\npath = \"src/lib.rs\"\n",
            ),
            ("src/lib.rs", "pub mod a;\npub mod b;\n"),
            ("src/a/.connor.jsonc", SPEC_ROOT),
            ("src/a/.connor.md", &md("component src/a\nuses src/b\n")),
            (
                "src/a/mod.rs",
                "pub const A: u8 = 1;\npub fn b() -> u8 {\n    crate::b::B\n}\n",
            ),
            ("src/b/.connor.jsonc", SPEC_ROOT),
            ("src/b/.connor.md", &md("component src/b\nuses src/a\n")),
            (
                "src/b/mod.rs",
                "pub const B: u8 = 2;\npub fn a() -> u8 {\n    crate::a::A\n}\n",
            ),
        ])
    }

    #[test]
    fn real_index_reports_a_cycle_unless_the_root_turns_it_off() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let report = run(&cyclic_workspace("component .\n"));
        assert_eq!(codes(&report), [(Code::C0015, "src/a/mod.rs", Some(3))]);
        assert_eq!(report.cycles.len(), 1);
        assert_eq!(report.cycles[0].members, ["src/a", "src/b"]);
        assert!(report.failed());
        let report = run(&cyclic_workspace("component .\nacyclic off\n"));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert!(report.cycles.is_empty());
    }

    #[test]
    fn real_index_counts_a_constant_as_a_dependency() {
        if !rust_analyzer_available() {
            crate::scope::test_skip::skipped("rust-analyzer not installed");
            return;
        }
        let report = run(&const_workspace("component src/a\n"));
        assert_eq!(codes(&report), [(Code::C0004, "src/a/mod.rs", Some(2))]);
        assert_eq!(
            report.diagnostics[0].message,
            "undeclared dependency: `src/a` uses `src/b` (uses constant `NAME`)"
        );
        let report = run(&const_workspace("component src/a\nuses src/b\n"));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }
}
