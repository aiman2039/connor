//! `connor check --mutants [component]` (#691): mutation testing of the `holds` evidence
//! with `cargo-mutants` (Rust `by` tests) and StrykerJS (Vitest `by` tests, `stryker.rs`).
//! It mutates only the non-test functions of the component that the Rust `by` tests of its
//! `holds` statements reach (SCIP calls), runs only those tests, and reports each mutant
//! that survives as the warning C0038 (weak evidence) at the `holds` line. `cargo-mutants`
//! works in its own temp copy of the tree; the user's checkout is never changed. Opt-in,
//! trusted repos only, through the evidence runner (the sandbox).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::super::components::ComponentHelpers;
use super::super::deps::DependencyHelpers;
use super::super::diagnostic::{Code, Diagnostic, Stage};
use super::run::{EvidenceRunner, TestTarget};
use super::stryker::{StrykerTool, VitestBy, VitestRun};
use super::{HoldsCheck, HoldsHelpers};
use crate::error::BackendError;
use crate::scip::{ScipGraph, ScipIndex, ScipSymbol};
use crate::scope::RepoTrust;
use crate::spec::{ClaimIds, SPEC_FILE};

/// The program Connor looks up; it is never fetched.
const PROGRAM: &str = "cargo-mutants";
/// How to install it (#633).
pub const MUTANTS_INSTALL: &str = "cargo install --locked cargo-mutants";
/// How often the progress of a run is read.
const POLL: Duration = Duration::from_millis(500);
/// Progress is reported at most this often.
const REPORT_EVERY: Duration = Duration::from_secs(5);

/// One `connor check --mutants` run.
pub struct MutantsRequest<'a> {
    pub workspace_root: &'a Path,
    pub scip: &'a ScipIndex,
    /// The component folder; `None`: every component with Rust `holds` evidence.
    pub component: Option<&'a str>,
    /// Runs `cargo-mutants` (the agent's sandbox for Connor).
    pub runner: Arc<dyn EvidenceRunner>,
    /// Time limit of the whole run; mutants not tested by then are not reported.
    pub limit: Duration,
    /// Called with the progress of the current run.
    pub progress: &'a (dyn Fn(&MutantsProgress) + Sync),
}

/// How far one `cargo-mutants` run is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutantsProgress {
    pub package: String,
    pub tested: usize,
    pub total: usize,
    pub survived: usize,
}

/// The result of `connor check --mutants`.
#[derive(Clone, Debug, Default)]
pub struct MutantsReport {
    /// Why nothing was checked: an untrusted repo, no tool for any run, no Rust or Vitest
    /// evidence.
    pub not_checked: Option<String>,
    /// Why the run stopped before every mutant was tested (time limit, a failed run, a
    /// missing tool for some of the runs).
    pub partial: Vec<String>,
    /// C0038, one per `holds` statement and surviving mutant.
    pub findings: Vec<Diagnostic>,
    pub counts: MutantCounts,
    /// The statements left out and why (no Rust test, no function reached).
    pub notes: Vec<String>,
}

/// Mutants by outcome, over every run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MutantCounts {
    /// Mutants found in the scoped functions.
    pub total: usize,
    pub caught: usize,
    /// Survived: every test still passed.
    pub missed: usize,
    pub timeout: usize,
    /// Did not build.
    pub unviable: usize,
}

impl MutantCounts {
    pub fn tested(&self) -> usize {
        self.caught + self.missed + self.timeout + self.unviable
    }
}

pub struct MutantsHelpers;

impl MutantsHelpers {
    /// Blocking: loads the components and the index, then runs `cargo-mutants` once per
    /// test package and Stryker once per Vitest folder. `Err` only for a component that
    /// does not exist or an index error.
    pub fn run(request: &MutantsRequest<'_>) -> Result<MutantsReport, BackendError> {
        let root = request.workspace_root;
        if let Err(why) = MutantsTool::trusted(RepoTrust::is_trusted(root), root) {
            return Ok(MutantsReport {
                not_checked: Some(why),
                ..MutantsReport::default()
            });
        }
        let folders = ComponentHelpers::scan(root)?;
        let components = ComponentHelpers::load(root, &folders)?.components;
        let names: Vec<&str> = components.iter().map(|c| c.folder.as_str()).collect();
        if let Some(only) = request.component
            && !names.contains(&only)
        {
            return Err(BackendError::BadRequest {
                reason: format!("`{only}` is not a component"),
            });
        }
        let graph = DependencyHelpers::load_scip_partial(root, request.scip)?;
        let input = HoldsCheck {
            workspace_root: root,
            components: &components,
            folders: &names,
            graph: &graph,
        };
        let plan = MutantsPlan::build(&input, request.component);
        let mut report = MutantsReport {
            notes: plan.notes,
            ..MutantsReport::default()
        };
        if plan.runs.is_empty() && plan.vitest.is_empty() {
            report.not_checked = Some(
                "no `holds` statement has a Rust `by` test that reaches a function of the component or a Vitest `by` test that imports a file of it"
                    .to_string(),
            );
            return Ok(report);
        }
        let mut missing = Vec::new();
        let cargo_mutants = if plan.runs.is_empty() {
            None
        } else {
            let found = MutantsTool::find(&MutantsTool::search_dirs());
            MutantsTool::gate(true, found, root)
                .map_err(|why| missing.push(why))
                .ok()
        };
        let stryker: Vec<Option<PathBuf>> = plan
            .vitest
            .iter()
            .map(|run| {
                let found = StrykerTool::find(&StrykerTool::search_dirs(root, &run.dir));
                StrykerTool::gate(found, &run.dir)
                    .map_err(|why| missing.push(why))
                    .ok()
            })
            .collect();
        if cargo_mutants.is_none() && stryker.iter().all(Option::is_none) {
            report.not_checked = Some(missing.join("; "));
            return Ok(report);
        }
        report
            .partial
            .extend(missing.into_iter().map(|why| format!("not checked: {why}")));
        let deadline = Instant::now() + request.limit;
        let left = || deadline.saturating_duration_since(Instant::now());
        if let Some(tool) = &cargo_mutants {
            for run in &plan.runs {
                if left().is_zero() {
                    report.partial.push(format!(
                        "time limit reached: package `{}` not tested",
                        run.package
                    ));
                    continue;
                }
                Self::execute(request, tool, run, left(), &mut report);
            }
        }
        for (run, tool) in plan.vitest.iter().zip(&stryker) {
            let Some(tool) = tool else { continue };
            if left().is_zero() {
                report.partial.push(format!(
                    "time limit reached: vitest `{}` not tested",
                    run.dir
                ));
                continue;
            }
            run.execute(request, tool, left(), &mut report);
        }
        report.findings.sort();
        Ok(report)
    }

    /// One `cargo-mutants` run, its outcomes read even when it stopped early.
    fn execute(
        request: &MutantsRequest<'_>,
        tool: &Path,
        run: &PackageRun,
        limit: Duration,
        report: &mut MutantsReport,
    ) {
        let out_dir = std::env::temp_dir().join(format!(
            "connor-mutants-{}-{}",
            std::process::id(),
            run.package
        ));
        let _ = std::fs::remove_dir_all(&out_dir);
        let outcomes_file = out_dir.join("mutants.out").join("outcomes.json");
        let argv = run.argv(tool, &out_dir);
        let done = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| Self::watch(&outcomes_file, &run.package, &done, request.progress));
            let result = request.runner.run(&argv, request.workspace_root, limit);
            done.store(true, Ordering::Relaxed);
            result
        });
        let parsed = std::fs::read_to_string(&outcomes_file)
            .map_err(|err| format!("no outcomes ({err})"))
            .and_then(|text| MutantOutcomes::parse(&text));
        let _ = std::fs::remove_dir_all(&out_dir);
        let stopped = match &result {
            Ok(out) if !out.success && parsed.is_err() => Some(Self::tail(&out.text)),
            Ok(_) => None,
            Err(err) => Some(err.clone()),
        };
        match parsed {
            Ok(outcomes) if outcomes.baseline_failed() => report.partial.push(format!(
                "package `{}`: the `by` tests fail without mutation, so no mutant was tested",
                run.package
            )),
            Ok(outcomes) => {
                let counts = outcomes.counts();
                if let Some(why) = stopped.filter(|_| counts.tested() < counts.total) {
                    report.partial.push(format!(
                        "package `{}`: {} of {} mutants tested: {why}",
                        run.package,
                        counts.tested(),
                        counts.total
                    ));
                }
                report.findings.extend(outcomes.findings(run));
                let c = &mut report.counts;
                c.total += counts.total;
                c.caught += counts.caught;
                c.missed += counts.missed;
                c.timeout += counts.timeout;
                c.unviable += counts.unviable;
            }
            Err(err) => report.partial.push(format!(
                "package `{}`: no result: {}",
                run.package,
                stopped.unwrap_or(err)
            )),
        }
    }

    /// Reads the outcomes file while `cargo-mutants` runs (it rewrites it after each
    /// mutant) and reports a change, at most every [`REPORT_EVERY`].
    fn watch(
        file: &Path,
        package: &str,
        done: &AtomicBool,
        progress: &(dyn Fn(&MutantsProgress) + Sync),
    ) {
        let mut last: Option<MutantsProgress> = None;
        let mut reported_at = Instant::now();
        while !done.load(Ordering::Relaxed) {
            std::thread::sleep(POLL);
            if reported_at.elapsed() < REPORT_EVERY {
                continue;
            }
            let Some(outcomes) = std::fs::read_to_string(file)
                .ok()
                .and_then(|text| MutantOutcomes::parse(&text).ok())
            else {
                continue;
            };
            let counts = outcomes.counts();
            let now = MutantsProgress {
                package: package.to_string(),
                tested: counts.tested(),
                total: counts.total,
                survived: counts.missed,
            };
            if now.total > 0 && last.as_ref() != Some(&now) {
                progress(&now);
                last = Some(now);
                reported_at = Instant::now();
            }
        }
    }

    fn tail(text: &str) -> String {
        let lines: Vec<&str> = text.trim().lines().rev().take(5).collect();
        lines.into_iter().rev().collect::<Vec<_>>().join("\n")
    }
}

/// Finds `cargo-mutants`.
pub(super) struct MutantsTool;

impl MutantsTool {
    /// `PATH`, then `$CARGO_HOME/bin` (default `~/.cargo/bin`), where `cargo install` puts it.
    fn search_dirs() -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        let cargo_home = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
        dirs.extend(cargo_home.map(|home| home.join("bin")));
        dirs
    }

    /// The first `cargo-mutants` program in `dirs`.
    pub(super) fn find(dirs: &[PathBuf]) -> Option<PathBuf> {
        let name = format!("{PROGRAM}{}", std::env::consts::EXE_SUFFIX);
        dirs.iter().map(|d| d.join(&name)).find(|p| p.is_file())
    }

    /// Why `--mutants` runs nothing in an untrusted repo (Rust and Vitest alike).
    pub(super) fn trusted(trusted: bool, root: &Path) -> Result<(), String> {
        if trusted {
            Ok(())
        } else {
            Err(RepoTrust::refusal(root))
        }
    }

    /// The program to run, or why `--mutants` checks nothing: an untrusted repo, then a
    /// missing program. Nothing is fetched.
    pub(super) fn gate(
        trusted: bool,
        tool: Option<PathBuf>,
        root: &Path,
    ) -> Result<PathBuf, String> {
        Self::trusted(trusted, root)?;
        tool.ok_or_else(|| {
            format!("`{PROGRAM}` is not installed; install it with `{MUTANTS_INSTALL}`")
        })
    }
}

/// What to mutate and which tests to run, one entry per test package.
#[derive(Debug, Default)]
pub(super) struct MutantsPlan {
    pub(super) runs: Vec<PackageRun>,
    /// Stryker runs, one per folder with a `package.json`.
    pub(super) vitest: Vec<VitestRun>,
    pub(super) notes: Vec<String>,
}

/// One `cargo-mutants` run: the package of the tests, the files and functions to mutate,
/// and the statements whose functions they are.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct PackageRun {
    pub(super) package: String,
    /// Repo-relative files to mutate.
    pub(super) files: BTreeSet<String>,
    /// Names of the functions to mutate (a filter; [`Covered`] decides).
    pub(super) names: BTreeSet<String>,
    /// Test paths for `--exact`.
    pub(super) tests: BTreeSet<String>,
    pub(super) statements: Vec<StatementCover>,
}

/// The functions one `holds` statement's tests reach.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StatementCover {
    pub(super) folder: String,
    pub(super) text: String,
    pub(super) line: usize,
    pub(super) covered: Vec<Covered>,
}

/// One function a statement covers, and the tests that reach it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Covered {
    pub(super) file: String,
    /// 1-based line of the function name.
    pub(super) line: u32,
    pub(super) name: String,
    pub(super) tests: Vec<String>,
}

impl MutantsPlan {
    pub(super) fn build(input: &HoldsCheck<'_>, only: Option<&str>) -> Self {
        let outcome = HoldsHelpers::usable_tests(input);
        let calls = Calls::new(input.graph);
        let mut plan = Self::default();
        let mut runs: BTreeMap<String, PackageRun> = BTreeMap::new();
        let mut vitest: BTreeMap<String, VitestRun> = BTreeMap::new();
        for component in input.components {
            if only.is_some_and(|o| o != component.folder) {
                continue;
            }
            for holds in component.spec.iter().flat_map(|s| &s.holds) {
                let id = ClaimIds::statement(&component.folder, &holds.text);
                let hops = outcome.witnesses.get(&id).map_or(&[][..], Vec::as_slice);
                let targets = outcome.targets.get(&id).map_or(&[][..], Vec::as_slice);
                // Per package: the test path and the functions it reaches.
                let mut by_package: BTreeMap<&str, Vec<(&str, Vec<&ScipSymbol>)>> = BTreeMap::new();
                let mut by_vitest: Vec<VitestBy<'_>> = Vec::new();
                for (hop, (_, target)) in hops.iter().zip(targets) {
                    let (package, path) = match target {
                        TestTarget::Rust { package, path } => (package, path),
                        TestTarget::Vitest { dir, file, title } => {
                            by_vitest.push(VitestBy {
                                dir,
                                file,
                                title,
                                repo_file: &hop.file,
                            });
                            continue;
                        }
                        TestTarget::Kani { .. } => continue,
                    };
                    let reached = calls.reached(&hop.to, |s| {
                        DependencyHelpers::owner(input.folders, &s.file)
                            == Some(component.folder.as_str())
                    });
                    by_package
                        .entry(package.as_str())
                        .or_default()
                        .push((path.as_str(), reached));
                }
                if by_package.is_empty() && by_vitest.is_empty() {
                    plan.notes.push(format!(
                        "{}: `holds \"{}\"` has no usable Rust or Vitest `by` test",
                        component.folder, holds.text
                    ));
                    continue;
                }
                let mut any = VitestRun::add(
                    &mut vitest,
                    input.graph,
                    input.folders,
                    (&component.folder, holds),
                    &by_vitest,
                );
                for (package, tests) in by_package {
                    let cover = Self::cover(&component.folder, holds, &tests);
                    if cover.covered.is_empty() {
                        continue;
                    }
                    any = true;
                    let run = runs.entry(package.to_string()).or_default();
                    run.package = package.to_string();
                    run.tests
                        .extend(tests.iter().map(|(t, _)| (*t).to_string()));
                    for c in &cover.covered {
                        run.files.insert(c.file.clone());
                        run.names.insert(c.name.clone());
                    }
                    run.statements.push(cover);
                }
                if !any {
                    plan.notes.push(format!(
                        "{}: the `by` tests of `holds \"{}\"` call no function and import no file of the component",
                        component.folder, holds.text
                    ));
                }
            }
        }
        plan.runs = runs.into_values().collect();
        plan.vitest = vitest.into_values().collect();
        plan
    }

    fn cover(
        folder: &str,
        holds: &crate::spec::Holds,
        tests: &[(&str, Vec<&ScipSymbol>)],
    ) -> StatementCover {
        let mut by_fn: BTreeMap<(&str, u32, &str), Vec<String>> = BTreeMap::new();
        for (test, reached) in tests {
            for symbol in reached {
                by_fn
                    .entry((symbol.file.as_str(), symbol.line, symbol.name.as_str()))
                    .or_default()
                    .push((*test).to_string());
            }
        }
        StatementCover {
            folder: folder.to_string(),
            text: holds.text.clone(),
            line: holds.line,
            covered: by_fn
                .into_iter()
                .map(|((file, line, name), tests)| Covered {
                    file: file.to_string(),
                    line,
                    name: name.to_string(),
                    tests,
                })
                .collect(),
        }
    }
}

impl PackageRun {
    /// `cargo-mutants mutants -p <package> -f <file>… -F <names> -- --exact <test>…`, its
    /// output in `out_dir`. `cargo-mutants` copies the tree to a temp folder and mutates
    /// the copy.
    pub(super) fn argv(&self, tool: &Path, out_dir: &Path) -> Vec<String> {
        let mut argv = vec![
            tool.to_string_lossy().into_owned(),
            "mutants".to_string(),
            "--colors".to_string(),
            "never".to_string(),
            "-p".to_string(),
            self.package.clone(),
            "-o".to_string(),
            out_dir.to_string_lossy().into_owned(),
        ];
        for file in &self.files {
            argv.extend(["-f".to_string(), file.clone()]);
        }
        let names: Vec<String> = self.names.iter().map(|n| regex::escape(n)).collect();
        argv.extend(["-F".to_string(), format!(r"\b({})\b", names.join("|"))]);
        argv.extend(["--".to_string(), "--".to_string(), "--exact".to_string()]);
        argv.extend(self.tests.iter().cloned());
        argv
    }
}

/// Calls between functions, test code included (a test calls the code it checks).
struct Calls<'g> {
    out: HashMap<&'g str, Vec<&'g str>>,
    symbols: HashMap<&'g str, &'g ScipSymbol>,
}

impl<'g> Calls<'g> {
    fn new(graph: &'g ScipGraph) -> Self {
        let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
        for r in graph.refs.iter().filter(|r| r.callee_callable) {
            if let Some(from) = r.from_id.as_deref() {
                out.entry(from).or_default().push(r.to_id.as_str());
            }
        }
        let symbols = graph
            .symbols
            .iter()
            .filter(|s| s.callable)
            .map(|s| (s.id.as_str(), s))
            .collect();
        Self { out, symbols }
    }

    /// The non-test Rust functions `keep` accepts that `start` reaches through calls.
    fn reached(&self, start: &str, keep: impl Fn(&ScipSymbol) -> bool) -> Vec<&'g ScipSymbol> {
        let mut found = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = VecDeque::from([start]);
        while let Some(at) = queue.pop_front() {
            for &next in self.out.get(at).into_iter().flatten() {
                if !seen.insert(next) {
                    continue;
                }
                if let Some(symbol) = self.symbols.get(next)
                    && !symbol.test
                    && symbol.file.ends_with(".rs")
                    && keep(symbol)
                {
                    found.push(*symbol);
                }
                queue.push_back(next);
            }
        }
        found
    }
}

/// `mutants.out/outcomes.json` of `cargo-mutants` (the fields Connor reads).
#[derive(Debug, Deserialize)]
pub(super) struct MutantOutcomes {
    pub(super) outcomes: Vec<MutantOutcome>,
    #[serde(default)]
    pub(super) total_mutants: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct MutantOutcome {
    pub(super) scenario: Scenario,
    /// `Success`, `CaughtMutant`, `MissedMutant`, `Unviable`, `Timeout`, `Failure`.
    pub(super) summary: String,
}

#[derive(Debug, Deserialize)]
pub(super) enum Scenario {
    Baseline,
    Mutant(Mutant),
}

#[derive(Debug, Deserialize)]
pub(super) struct Mutant {
    /// `a/src/lib.rs:6:5: replace is_big -> bool with true`.
    pub(super) name: String,
    pub(super) file: String,
    pub(super) function: Option<MutantFn>,
}

#[derive(Debug, Deserialize)]
pub(super) struct MutantFn {
    pub(super) function_name: String,
    pub(super) span: Span,
}

#[derive(Debug, Deserialize)]
pub(super) struct Span {
    pub(super) start: Position,
    pub(super) end: Position,
}

#[derive(Debug, Deserialize)]
pub(super) struct Position {
    pub(super) line: u32,
}

impl MutantOutcomes {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|err| format!("cannot read the outcomes: {err}"))
    }

    fn baseline_failed(&self) -> bool {
        self.outcomes
            .iter()
            .any(|o| matches!(o.scenario, Scenario::Baseline) && o.summary != "Success")
    }

    pub(super) fn counts(&self) -> MutantCounts {
        let mut out = MutantCounts {
            total: self.total_mutants,
            ..MutantCounts::default()
        };
        for o in &self.outcomes {
            if matches!(o.scenario, Scenario::Baseline) {
                continue;
            }
            match o.summary.as_str() {
                "CaughtMutant" => out.caught += 1,
                "MissedMutant" => out.missed += 1,
                "Timeout" => out.timeout += 1,
                "Unviable" => out.unviable += 1,
                _ => {}
            }
        }
        out.total = out.total.max(out.tested());
        out
    }

    /// C0038 for each surviving mutant in a function a statement of `run` covers.
    pub(super) fn findings(&self, run: &PackageRun) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for outcome in self.outcomes.iter().filter(|o| o.summary == "MissedMutant") {
            let Scenario::Mutant(mutant) = &outcome.scenario else {
                continue;
            };
            let Some(function) = &mutant.function else {
                continue;
            };
            for statement in &run.statements {
                let hit = statement.covered.iter().find(|c| {
                    c.file == mutant.file
                        && (function.span.start.line..=function.span.end.line).contains(&c.line)
                });
                if let Some(covered) = hit {
                    out.push(Self::finding(
                        statement,
                        covered,
                        mutant,
                        &function.function_name,
                    ));
                }
            }
        }
        out
    }

    fn finding(
        statement: &StatementCover,
        covered: &Covered,
        mutant: &Mutant,
        function: &str,
    ) -> Diagnostic {
        let tests: Vec<String> = covered.tests.iter().map(|t| format!("`{t}`")).collect();
        let verb = if tests.len() == 1 { "passes" } else { "pass" };
        Diagnostic {
            file: ComponentHelpers::rel_file(&statement.folder, SPEC_FILE),
            line: Some(statement.line),
            code: Code::C0038,
            message: format!(
                "`holds \"{}\"`: weak evidence: the mutant `{}` survives; {} still {verb}",
                statement.text,
                mutant.name,
                tests.join(", ")
            ),
            help: Some(format!(
                "assert on what `{function}` returns or changes, so the test fails for this mutant"
            )),
            component: Some(statement.folder.clone()),
            target: Some(statement.text.clone()),
            stage: Stage::Flows,
        }
    }
}

/// The `--explain` page of C0038.
pub(in crate::check) const C0038: &str = r#"C0038: a mutant survives the tests of a `holds` statement (weak evidence, warning).

`connor check --mutants [component]` runs `cargo-mutants` (opt-in, trusted repos only,
through the agent's sandbox). It mutates only the non-test functions of the component
that the Rust `by` tests of its `holds` statements reach through calls (the SCIP index),
and runs only those tests. `cargo-mutants` works in a temp copy of the tree; the
checkout is not changed. A mutant that no test catches is C0038 at the `holds` line: it
names the statement, the mutation and the tests that still pass. Without `cargo-mutants`
nothing runs and the run is not checked (install it with
`cargo install --locked cargo-mutants`; Connor never fetches it).

Vitest `by` tests (`by <file> "<title>"`) go through StrykerJS the same way: it mutates
only the component's files that the test file imports (the SCIP index), runs only those
test files in its own sandbox under a temp dir, and a mutant that the `by` tests reach
but none of them kills is C0038. It needs `@stryker-mutator/core` and
`@stryker-mutator/vitest-runner` in the project (`npm install --save-dev
@stryker-mutator/core @stryker-mutator/vitest-runner`).

Why it matters: a `by` test that passes when the code is broken (no assertion, or an
assertion that does not look at the result) proves nothing, but makes the statement look
proven.

Example:

    a/.connor.md:
      holds "Big values are flagged"
        by a.tests::flags_big

    warning[C0038]: `holds "Big values are flagged"`: weak evidence: the mutant `a/src/lib.rs:6:5: replace is_big -> bool with true` survives; `tests::flags_big` still passes
      --> a/.connor.md:3

Fix: make the test check the result (an assertion that fails for this mutant), or add a
test to the `by` lines. A plain `connor check` and `--evidence` never report C0038.

Suppress: you cannot suppress C0038. It is a warning and does not fail the check.

Stage: 4 of 4 (flows). Only `connor check --mutants` reports it.
"#;

#[cfg(test)]
#[path = "mutants_test.rs"]
mod tests;
