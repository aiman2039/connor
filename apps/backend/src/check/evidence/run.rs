//! Runs the `by` tests of `holds` statements (`connor check --evidence`, the turn gate) and
//! keeps each pass in `.connor-cache/evidence/`. A pass counts only while its key matches:
//! the test, the toolchain files, and the sources of the component and of every component
//! it depends on. A plain check reads the cache and runs nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::super::components::{Component, ComponentHelpers};
use super::super::deps::Edge;
use super::super::diagnostic::{Code, Diagnostic, Stage};
use crate::scope::RepoTrust;
use crate::spec::{ClaimIds, Holds, SPEC_FILE};

/// Time limit for one `cargo test`, `vitest` or `cargo kani` run.
const RUN_TIMEOUT: Duration = Duration::from_mins(15);
/// Output kept per failed test.
const TAIL_BYTES: usize = 2_000;
/// Files that pin the toolchain and the dependencies; part of every key.
const TOOLCHAIN_FILES: [&str; 3] = ["rust-toolchain.toml", "Cargo.lock", "package-lock.json"];
/// Where passes are kept, under the repo root.
const CACHE_DIR: &str = ".connor-cache/evidence";

/// Runs one test command. The caller decides how (the agent's sandbox for Connor).
pub trait EvidenceRunner: Send + Sync {
    /// Runs `argv` in `cwd` without a shell; `Err` when it cannot start or times out.
    fn run(&self, argv: &[String], cwd: &Path, timeout: Duration) -> Result<RunOutput, String>;
}

/// The end of one test command.
pub struct RunOutput {
    pub success: bool,
    /// Stdout then stderr.
    pub text: String,
}

/// Whether a check runs the evidence tests.
#[derive(Clone, Default)]
pub enum EvidenceMode {
    /// Read cached passes only (plain `connor check`).
    #[default]
    Cached,
    /// Run the tests that have no current pass. `only`: the component folders whose
    /// statements run (`None`: all).
    Run {
        runner: Arc<dyn EvidenceRunner>,
        only: Option<Vec<String>>,
    },
}

impl std::fmt::Debug for EvidenceMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cached => f.write_str("Cached"),
            Self::Run { only, .. } => f.debug_struct("Run").field("only", only).finish(),
        }
    }
}

/// How to run one `by` test.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::check) enum TestTarget {
    /// `cargo test -p <package> -- --exact <path>`.
    Rust { package: String, path: String },
    /// `npx vitest run <file> -t <title>` in `dir` (the folder with the `package.json`).
    Vitest {
        dir: String,
        file: String,
        title: String,
    },
    /// `cargo kani --harness <harness>` in `dir` (the folder with the crate's `Cargo.toml`).
    Kani { dir: String, harness: String },
}

/// The tests of each statement, by claim id: (`by` line, target).
pub(in crate::check) type Targets = BTreeMap<String, Vec<(usize, TestTarget)>>;

impl TestTarget {
    /// The target of a Rust test from its SCIP symbol
    /// (`rust-analyzer cargo <package> <version> a/b/tests/name().`).
    pub(in crate::check) fn rust(symbol: &str) -> Option<Self> {
        let parts: Vec<&str> = symbol.splitn(5, ' ').collect();
        let [_, _, package, _, descriptors] = parts.as_slice() else {
            return None;
        };
        let path = descriptors
            .trim_end_matches('.')
            .trim_end_matches("()")
            .replace(['/', '#'], "::");
        (!package.is_empty() && !path.is_empty()).then(|| Self::Rust {
            package: (*package).to_string(),
            path,
        })
    }

    /// The target of a vitest test: run from the nearest folder with a `package.json`.
    pub(in crate::check) fn vitest(workspace_root: &Path, file: &str, title: &str) -> Self {
        let mut dir = file.rsplit_once('/').map_or(".", |(d, _)| d).to_string();
        while dir != "." && !workspace_root.join(&dir).join("package.json").is_file() {
            dir = dir.rsplit_once('/').map_or(".", |(d, _)| d).to_string();
        }
        let file = match file.strip_prefix(&format!("{dir}/")) {
            Some(rest) if dir != "." => rest.to_string(),
            _ => file.to_string(),
        };
        Self::Vitest {
            dir,
            file,
            title: title.to_string(),
        }
    }

    /// As shown in findings: the test path, or `file "title"`.
    fn text(&self) -> String {
        match self {
            Self::Rust { path, .. } => path.clone(),
            Self::Vitest { dir, file, title } => format!("{dir}/{file} \"{title}\""),
            Self::Kani { harness, .. } => format!("kani {harness}"),
        }
    }
}

/// What [`EvidenceHelpers::run`] reads.
pub(in crate::check) struct EvidenceRun<'a> {
    pub(in crate::check) workspace_root: &'a Path,
    pub(in crate::check) components: &'a [Component],
    pub(in crate::check) edges: &'a [Edge],
    pub(in crate::check) targets: &'a Targets,
    pub(in crate::check) mode: &'a EvidenceMode,
}

/// The result of the evidence of every statement.
#[derive(Default)]
pub(in crate::check) struct EvidenceOutcome {
    /// C0032: an evidence test that fails.
    pub(in crate::check) findings: Vec<Diagnostic>,
    /// Statement claims whose every test passed at the current key.
    pub(in crate::check) proven: BTreeSet<String>,
    /// Why a statement's evidence did not run, by claim id.
    pub(in crate::check) not_run: BTreeMap<String, String>,
    /// The evidence tier of each statement whose every test is usable, by claim id.
    pub(in crate::check) tiers: BTreeMap<String, super::EvidenceTier>,
}

/// One statement whose tests are all usable.
struct Statement<'a> {
    id: String,
    folder: &'a str,
    holds: &'a Holds,
    tests: &'a [(usize, TestTarget)],
}

pub(in crate::check) struct EvidenceHelpers;

impl EvidenceHelpers {
    pub(in crate::check) fn run(input: &EvidenceRun<'_>) -> EvidenceOutcome {
        let statements = Self::statements(input);
        let mut keys = KeyBuilder::new(input);
        let mut results: BTreeMap<&TestTarget, TestResult> = BTreeMap::new();
        let mut to_run: Vec<&TestTarget> = Vec::new();
        for statement in &statements {
            for (_, target) in statement.tests {
                if results.contains_key(target) || to_run.contains(&target) {
                    continue;
                }
                let key = keys.key(statement.folder, target);
                if Self::cached(input.workspace_root, &key) {
                    results.insert(target, TestResult::Passed);
                } else if let Some(why) = Self::why_not(input, statement.folder) {
                    results.insert(target, TestResult::NotRun(why));
                } else {
                    to_run.push(target);
                }
            }
        }
        if let EvidenceMode::Run { runner, .. } = input.mode {
            let kani = Runs::kani_missing(&to_run);
            let ran = Runs::execute(input.workspace_root, runner.as_ref(), &to_run, kani);
            for (target, result) in ran {
                if result == TestResult::Passed {
                    let folder = statements
                        .iter()
                        .find(|s| s.tests.iter().any(|(_, t)| t == target))
                        .map_or(".", |s| s.folder);
                    Self::store(input.workspace_root, &keys.key(folder, target));
                }
                results.insert(target, result);
            }
        }
        Self::outcome(&statements, &results)
    }

    /// Why the evidence of `folder` does not run in this check; `None` when it runs.
    fn why_not(input: &EvidenceRun<'_>, folder: &str) -> Option<String> {
        match input.mode {
            EvidenceMode::Cached => Some("evidence not run".to_string()),
            EvidenceMode::Run { only, .. } => {
                if only
                    .as_ref()
                    .is_some_and(|o| !o.iter().any(|f| f == folder))
                {
                    Some("evidence not run".to_string())
                } else if !RepoTrust::is_trusted(input.workspace_root) {
                    Some(format!(
                        "evidence not run: {}",
                        RepoTrust::refusal(input.workspace_root)
                    ))
                } else {
                    None
                }
            }
        }
    }

    /// Every `holds` whose `by` tests are all usable (else C0029 already decides it).
    fn statements<'a>(input: &'a EvidenceRun<'a>) -> Vec<Statement<'a>> {
        let mut out = Vec::new();
        for component in input.components {
            let Some(spec) = &component.spec else {
                continue;
            };
            for holds in &spec.holds {
                let id = ClaimIds::statement(&component.folder, &holds.text);
                if let Some(tests) = input.targets.get(&id)
                    && !tests.is_empty()
                    && tests.len() == holds.by.len()
                {
                    out.push(Statement {
                        id,
                        folder: &component.folder,
                        holds,
                        tests,
                    });
                }
            }
        }
        out
    }

    fn outcome(
        statements: &[Statement<'_>],
        results: &BTreeMap<&TestTarget, TestResult>,
    ) -> EvidenceOutcome {
        let mut out = EvidenceOutcome::default();
        for statement in statements {
            let mut all_passed = true;
            for (line, target) in statement.tests {
                match results.get(target) {
                    Some(TestResult::Passed) => {}
                    Some(TestResult::Failed(tail)) => {
                        all_passed = false;
                        out.findings
                            .push(Self::failure(statement, *line, target, tail));
                    }
                    Some(TestResult::NotRun(why)) => {
                        all_passed = false;
                        out.not_run.insert(statement.id.clone(), why.clone());
                    }
                    None => all_passed = false,
                }
            }
            if all_passed {
                out.proven.insert(statement.id.clone());
            }
        }
        out
    }

    fn failure(
        statement: &Statement<'_>,
        line: usize,
        target: &TestTarget,
        tail: &str,
    ) -> Diagnostic {
        Diagnostic {
            file: ComponentHelpers::rel_file(statement.folder, SPEC_FILE),
            line: Some(line),
            code: Code::C0032,
            message: format!(
                "`holds \"{}\"`: the test `{}` fails\n{tail}",
                statement.holds.text,
                target.text()
            ),
            help: Some("fix the code so the statement holds again; change the test only with the statement (a spec change)".to_string()),
            component: Some(statement.folder.to_string()),
            target: Some(statement.holds.text.clone()),
            stage: Stage::Flows,
        }
    }

    fn cached(workspace_root: &Path, key: &str) -> bool {
        workspace_root.join(CACHE_DIR).join(key).is_file()
    }

    /// A failed write only means the test runs again next time.
    fn store(workspace_root: &Path, key: &str) {
        let dir = workspace_root.join(CACHE_DIR);
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join(key), "pass\n");
        }
    }
}

/// The result of one test.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TestResult {
    Passed,
    /// The end of the output.
    Failed(String),
    NotRun(String),
}

/// Cache keys: the test, the toolchain files, and the sources of the component and of
/// the components it depends on (transitively). Hashes are kept per folder for one run.
struct KeyBuilder<'a> {
    workspace_root: &'a Path,
    edges: &'a [Edge],
    folders: Vec<&'a str>,
    toolchain: String,
    sources: BTreeMap<String, String>,
}

impl<'a> KeyBuilder<'a> {
    fn new(input: &'a EvidenceRun<'a>) -> Self {
        let mut toolchain = String::new();
        for name in TOOLCHAIN_FILES {
            toolchain.push_str(
                &std::fs::read_to_string(input.workspace_root.join(name)).unwrap_or_default(),
            );
            toolchain.push('\0');
        }
        Self {
            workspace_root: input.workspace_root,
            edges: input.edges,
            folders: input.components.iter().map(|c| c.folder.as_str()).collect(),
            toolchain: crate::scope::ScopeHelpers::sha256_hex(&toolchain),
            sources: BTreeMap::new(),
        }
    }

    fn key(&mut self, folder: &str, target: &TestTarget) -> String {
        let mut closure: BTreeSet<&str> = BTreeSet::new();
        let mut stack = vec![folder.to_string()];
        while let Some(next) = stack.pop() {
            let Some(known) = self.folders.iter().copied().find(|f| *f == next) else {
                continue;
            };
            if closure.insert(known) {
                stack.extend(
                    self.edges
                        .iter()
                        .filter(|e| e.from == known)
                        .map(|e| e.to.clone()),
                );
            }
        }
        let mut text = format!("{target:?}\0{}\0", self.toolchain);
        for dep in closure {
            text.push_str(dep);
            text.push('\0');
            text.push_str(&self.sources_of(dep));
            text.push('\0');
        }
        crate::scope::ScopeHelpers::sha256_hex(&text)
    }

    /// One hash over the files under `folder` (git-ignore aware), paths and contents.
    fn sources_of(&mut self, folder: &str) -> String {
        if let Some(hash) = self.sources.get(folder) {
            return hash.clone();
        }
        let root = self.workspace_root.join(folder);
        let mut files: Vec<std::path::PathBuf> = ignore::WalkBuilder::new(&root)
            .hidden(true)
            .filter_entry(|e| !matches!(e.file_name().to_str(), Some("target" | "node_modules")))
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .map(ignore::DirEntry::into_path)
            .collect();
        files.sort();
        let mut hasher = Sha256::new();
        for path in files {
            hasher.update(
                path.strip_prefix(&root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .as_bytes(),
            );
            hasher.update([0]);
            hasher.update(std::fs::read(&path).unwrap_or_default());
            hasher.update([0]);
        }
        let hash = hasher.finalize().iter().fold(String::new(), |mut out, b| {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{b:02x}"));
            out
        });
        self.sources.insert(folder.to_string(), hash.clone());
        hash
    }
}

/// Runs targets: one `cargo test` per package, one `vitest` run per test.
struct Runs;

impl Runs {
    /// Why Kani harnesses cannot run here (#633: a missing tool is `unchecked`, never a
    /// failure); `None` when `cargo-kani` is on `PATH` or no harness is to run.
    fn kani_missing(targets: &[&TestTarget]) -> Option<String> {
        let any = targets.iter().any(|t| matches!(t, TestTarget::Kani { .. }));
        (any && which::which("cargo-kani").is_err()).then(|| {
            "evidence not run: cargo-kani is not installed (`cargo install --locked kani-verifier && cargo kani setup`)".to_string()
        })
    }

    /// Runs `targets`; Kani harnesses are not run (only marked) when `kani_missing` says why.
    fn execute<'t>(
        workspace_root: &Path,
        runner: &dyn EvidenceRunner,
        targets: &[&'t TestTarget],
        kani_missing: Option<String>,
    ) -> Vec<(&'t TestTarget, TestResult)> {
        let mut out = Vec::new();
        let mut packages: BTreeMap<&str, Vec<&'t TestTarget>> = BTreeMap::new();
        for target in targets {
            match target {
                TestTarget::Rust { package, .. } => {
                    packages.entry(package.as_str()).or_default().push(target);
                }
                TestTarget::Vitest { dir, file, title } => {
                    let argv = Self::vitest_argv(file, title);
                    let result = match runner.run(&argv, &workspace_root.join(dir), RUN_TIMEOUT) {
                        Ok(run) if run.success => TestResult::Passed,
                        Ok(run) => TestResult::Failed(Self::tail(&run.text)),
                        Err(err) => TestResult::Failed(err),
                    };
                    out.push((*target, result));
                }
                TestTarget::Kani { dir, harness } => {
                    let result = match &kani_missing {
                        Some(why) => TestResult::NotRun(why.clone()),
                        None => {
                            let argv: Vec<String> = ["cargo", "kani", "--harness", harness]
                                .iter()
                                .map(ToString::to_string)
                                .collect();
                            match runner.run(&argv, &workspace_root.join(dir), RUN_TIMEOUT) {
                                Ok(run) if run.success => TestResult::Passed,
                                Ok(run) => TestResult::Failed(Self::tail(&run.text)),
                                Err(err) => TestResult::Failed(err),
                            }
                        }
                    };
                    out.push((*target, result));
                }
            }
        }
        for (package, group) in packages {
            out.extend(Self::cargo(workspace_root, runner, package, &group));
        }
        out
    }

    fn cargo<'t>(
        workspace_root: &Path,
        runner: &dyn EvidenceRunner,
        package: &str,
        group: &[&'t TestTarget],
    ) -> Vec<(&'t TestTarget, TestResult)> {
        let paths: Vec<&str> = group
            .iter()
            .filter_map(|t| match t {
                TestTarget::Rust { path, .. } => Some(path.as_str()),
                TestTarget::Vitest { .. } | TestTarget::Kani { .. } => None,
            })
            .collect();
        let mut argv: Vec<String> = ["cargo", "test", "-p", package, "--", "--exact"]
            .iter()
            .map(ToString::to_string)
            .collect();
        argv.extend(paths.iter().map(ToString::to_string));
        let run = runner.run(&argv, workspace_root, RUN_TIMEOUT);
        group
            .iter()
            .zip(paths)
            .map(|(target, path)| {
                let result = match &run {
                    Err(err) => TestResult::Failed(err.clone()),
                    Ok(run) => Self::rust_result(&run.text, path),
                };
                (*target, result)
            })
            .collect()
    }

    /// `test <path> ... ok` passes; anything else (FAILED, ignored, not run because the
    /// build failed) fails with the end of the output.
    fn rust_result(text: &str, path: &str) -> TestResult {
        let line = format!("test {path} ... ");
        match text.lines().find_map(|l| l.strip_prefix(&line)) {
            Some(rest) if rest.trim() == "ok" => TestResult::Passed,
            Some(rest) => {
                let section = format!("---- {path} stdout ----");
                let detail = text.split_once(&section).map_or(text, |(_, after)| {
                    after.split("\n---- ").next().unwrap_or(after)
                });
                TestResult::Failed(format!("{}\n{}", rest.trim(), Self::tail(detail)))
            }
            None => TestResult::Failed(format!("the test did not run\n{}", Self::tail(text))),
        }
    }

    /// One vitest test. The sandbox keeps `node_modules` read-only, so the config is loaded
    /// without the temp file vite bundles it to (`--configLoader runner`), and neither the
    /// result cache (`--no-cache`) nor the module cache in `node_modules/.vitest-cache`
    /// (`--no-fsModuleCache`) is written.
    pub(super) fn vitest_argv(file: &str, title: &str) -> Vec<String> {
        [
            "npx",
            "vitest",
            "run",
            "--configLoader",
            "runner",
            "--no-cache",
            "--no-fsModuleCache",
            file,
            "-t",
        ]
        .iter()
        .map(ToString::to_string)
        .chain([Self::title_pattern(title)])
        .collect()
    }

    /// A vitest `-t` pattern that matches `title` literally at the end of the full name.
    fn title_pattern(title: &str) -> String {
        let mut out = String::new();
        for c in title.chars() {
            if "\\^$.|?*+()[]{}/".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('$');
        out
    }

    fn tail(text: &str) -> String {
        let text = text.trim();
        if text.len() <= TAIL_BYTES {
            return text.to_string();
        }
        let mut cut = text.len() - TAIL_BYTES;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        format!("…{}", &text[cut..])
    }
}

#[cfg(test)]
#[path = "run_test.rs"]
mod tests;
