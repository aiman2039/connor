//! The Vitest side of `connor check --mutants` (#691): StrykerJS (`@stryker-mutator/core`
//! with the vitest runner) mutates the component's files that the Vitest `by` tests of its
//! `holds` statements import (SCIP references from the test file), runs only those test
//! files, and each mutant that the `by` tests of a statement reach but none of them kills
//! is C0038. Stryker works in its own sandbox under a temp dir (`tempDirName`), writes its
//! report and the vitest caches there, and never touches the checkout.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use super::super::components::ComponentHelpers;
use super::super::deps::DependencyHelpers;
use super::super::diagnostic::{Code, Diagnostic, Stage};
use super::mutants::{MutantCounts, MutantsReport, MutantsRequest};
use crate::scip::ScipGraph;
use crate::spec::SPEC_FILE;

/// The program Connor looks up; it is never fetched.
const PROGRAM: &str = "stryker";
/// The test runner plugin it needs.
const VITEST_RUNNER: &str = "@stryker-mutator/vitest-runner";
/// How to install both, in the folder with the `package.json` (#633).
pub const STRYKER_INSTALL: &str =
    "npm install --save-dev @stryker-mutator/core @stryker-mutator/vitest-runner";
/// Source files Stryker can mutate.
const SOURCE_EXTENSIONS: [&str; 8] = ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"];

/// The vitest config Stryker runs: the project's own (`vitest.config.*`, else
/// `vite.config.*`, from the sandbox folder), with the vite cache and the vitest module
/// cache moved out of `node_modules`, which the sandbox keeps read-only.
const VITEST_CONFIG: &str = r#"// Written by `connor check --mutants`.
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const names = ['vitest.config', 'vite.config'].flatMap((n) =>
  ['ts', 'mts', 'cts', 'js', 'mjs', 'cjs'].map((e) => `${n}.${e}`),
);
const found = names.map((n) => join(process.cwd(), n)).find((p) => existsSync(p));
let base = found ? (await import(pathToFileURL(found).href)).default : {};
if (typeof base === 'function') base = await base({ command: 'serve', mode: 'test' });
base = (await base) ?? {};
const test = base.test ?? {};
export default {
  ...base,
  cacheDir: __CACHE_DIR__,
  test: { ...test, experimental: { ...(test.experimental ?? {}), fsModuleCache: false } },
};
"#;

/// Finds `stryker`.
pub(super) struct StrykerTool;

impl StrykerTool {
    /// `node_modules/.bin` of `dir` and of each folder above it up to the repo root, then
    /// `PATH`.
    pub(super) fn search_dirs(root: &Path, dir: &str) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let mut at = (dir != ".").then(|| dir.to_string());
        while let Some(d) = at {
            dirs.push(root.join(&d).join("node_modules").join(".bin"));
            at = d.rsplit_once('/').map(|(up, _)| up.to_string());
        }
        dirs.push(root.join("node_modules").join(".bin"));
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        dirs
    }

    /// The first `stryker` in `dirs`. One in a `node_modules/.bin` counts only with the
    /// vitest runner installed next to it.
    pub(super) fn find(dirs: &[PathBuf]) -> Option<PathBuf> {
        let name = if cfg!(windows) {
            format!("{PROGRAM}.cmd")
        } else {
            PROGRAM.to_string()
        };
        dirs.iter().map(|d| d.join(&name)).find(|p| {
            if !p.is_file() {
                return false;
            }
            let modules = p
                .parent()
                .filter(|bin| bin.ends_with(Path::new("node_modules").join(".bin")))
                .and_then(Path::parent);
            modules.is_none_or(|m| m.join(VITEST_RUNNER).join("package.json").is_file())
        })
    }

    /// The program, or why the Vitest tests of `dir` are not mutated. Nothing is fetched.
    pub(super) fn gate(tool: Option<PathBuf>, dir: &str) -> Result<PathBuf, String> {
        tool.ok_or_else(|| {
            format!(
                "`{PROGRAM}` (with `{VITEST_RUNNER}`) is not installed for `{dir}`; install it there with `{STRYKER_INSTALL}`"
            )
        })
    }
}

/// One Stryker run: the files to mutate and the test files to run, relative to `dir`.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct VitestRun {
    /// The folder with the `package.json` (repo-relative, `.` for the root).
    pub(super) dir: String,
    pub(super) mutate: BTreeSet<String>,
    pub(super) test_files: BTreeSet<String>,
    pub(super) statements: Vec<VitestCover>,
}

/// The files one `holds` statement's Vitest tests import, and the tests.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct VitestCover {
    pub(super) folder: String,
    pub(super) text: String,
    pub(super) line: usize,
    /// Relative to the run's `dir`.
    pub(super) files: BTreeSet<String>,
    pub(super) tests: Vec<VitestTest>,
}

/// One Vitest `by` test, its file relative to the run's `dir`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VitestTest {
    pub(super) file: String,
    pub(super) title: String,
}

/// A Vitest `by` test of one statement: run folder, file (relative to it), title, and the
/// repo-relative test file.
pub(super) struct VitestBy<'a> {
    pub(super) dir: &'a str,
    pub(super) file: &'a str,
    pub(super) title: &'a str,
    pub(super) repo_file: &'a str,
}

impl VitestRun {
    /// Adds one statement's Vitest tests to the runs of their folders; `false` when they
    /// import no source file of the component.
    pub(super) fn add(
        runs: &mut BTreeMap<String, VitestRun>,
        graph: &ScipGraph,
        folders: &[&str],
        statement: (&str, &crate::spec::Holds),
        tests: &[VitestBy<'_>],
    ) -> bool {
        let (folder, holds) = statement;
        let mut by_dir: BTreeMap<&str, Vec<&VitestBy<'_>>> = BTreeMap::new();
        for test in tests {
            by_dir.entry(test.dir).or_default().push(test);
        }
        let mut any = false;
        for (dir, tests) in by_dir {
            let mut files = BTreeSet::new();
            for test in &tests {
                files.extend(Self::imported(graph, folders, folder, dir, test.repo_file));
            }
            if files.is_empty() {
                continue;
            }
            any = true;
            let run = runs.entry(dir.to_string()).or_default();
            run.dir = dir.to_string();
            run.mutate.extend(files.iter().cloned());
            run.test_files
                .extend(tests.iter().map(|t| t.file.to_string()));
            run.statements.push(VitestCover {
                folder: folder.to_string(),
                text: holds.text.clone(),
                line: holds.line,
                files,
                tests: tests
                    .iter()
                    .map(|t| VitestTest {
                        file: t.file.to_string(),
                        title: t.title.to_string(),
                    })
                    .collect(),
            });
        }
        any
    }

    /// The non-test source files of `component` under `dir` that `test_file` references in
    /// the index, relative to `dir`.
    pub(super) fn imported(
        graph: &ScipGraph,
        folders: &[&str],
        component: &str,
        dir: &str,
        test_file: &str,
    ) -> BTreeSet<String> {
        graph
            .refs
            .iter()
            .filter(|r| r.from_file == test_file && r.to_file != test_file)
            .map(|r| r.to_file.as_str())
            .filter(|file| DependencyHelpers::owner(folders, file) == Some(component))
            .filter(|file| Self::is_source(file))
            .filter_map(|file| Self::relative(dir, file))
            .collect()
    }

    fn is_source(file: &str) -> bool {
        let name = file.rsplit('/').next().unwrap_or(file);
        let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
        SOURCE_EXTENSIONS.contains(&ext)
            && ![".test.", ".spec.", ".d."].iter().any(|m| name.contains(m))
    }

    fn relative(dir: &str, file: &str) -> Option<String> {
        if dir == "." {
            return Some(file.to_string());
        }
        file.strip_prefix(&format!("{dir}/"))
            .map(ToString::to_string)
    }

    /// The Stryker config: mutate only `mutate`, run only `test_files` (per-test coverage,
    /// no bail, so each mutant lists every test that kills it), the JSON report, the
    /// sandbox and the vitest caches in `out_dir`.
    pub(super) fn config(&self, out_dir: &Path) -> serde_json::Value {
        let path = |name: &str| out_dir.join(name).to_string_lossy().into_owned();
        serde_json::json!({
            "testRunner": "vitest",
            "plugins": [VITEST_RUNNER],
            "mutate": self.mutate,
            "testFiles": self.test_files,
            "reporters": ["json"],
            "jsonReporter": { "fileName": path("mutation.json") },
            "tempDirName": path("sandbox"),
            "cleanTempDir": "always",
            "ignorePatterns": ["/target", "/.connor-cache"],
            "coverageAnalysis": "perTest",
            "disableBail": true,
            "incremental": false,
            "vitest": { "configFile": path("vitest.config.mjs") },
        })
    }

    /// The wrapper vitest config, its caches in `out_dir`.
    pub(super) fn vitest_config(out_dir: &Path) -> String {
        let cache = out_dir.join("vite-cache").to_string_lossy().into_owned();
        VITEST_CONFIG.replace(
            "__CACHE_DIR__",
            &serde_json::Value::String(cache).to_string(),
        )
    }

    /// One Stryker run in the sandbox runner; its report read when it finished.
    pub(super) fn execute(
        &self,
        request: &MutantsRequest<'_>,
        tool: &Path,
        limit: Duration,
        report: &mut MutantsReport,
    ) {
        let name = format!("vitest `{}`", self.dir);
        let tag: String = self
            .dir
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let out_dir =
            std::env::temp_dir().join(format!("connor-stryker-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out_dir);
        // Canonical: vitest matches test files by real path, and the macOS temp dir is a
        // symlink (`/var` -> `/private/var`).
        let out_dir = std::fs::create_dir_all(&out_dir)
            .and_then(|()| out_dir.canonicalize())
            .unwrap_or(out_dir);
        let config_file = out_dir.join("stryker.config.json");
        let written = std::fs::create_dir_all(&out_dir)
            .and_then(|()| {
                std::fs::write(
                    out_dir.join("vitest.config.mjs"),
                    Self::vitest_config(&out_dir),
                )
            })
            .and_then(|()| std::fs::write(&config_file, self.config(&out_dir).to_string()));
        if let Err(err) = written {
            report
                .partial
                .push(format!("{name}: cannot write the Stryker config: {err}"));
            return;
        }
        let argv = vec![
            tool.to_string_lossy().into_owned(),
            "run".to_string(),
            config_file.to_string_lossy().into_owned(),
        ];
        let cwd = request.workspace_root.join(&self.dir);
        let result = request.runner.run(&argv, &cwd, limit);
        let parsed = std::fs::read_to_string(out_dir.join("mutation.json"))
            .map_err(|err| format!("no report ({err})"))
            .and_then(|text| StrykerReport::parse(&text));
        let _ = std::fs::remove_dir_all(&out_dir);
        match parsed {
            Ok(parsed) => {
                let counts = parsed.counts();
                (request.progress)(&super::mutants::MutantsProgress {
                    package: name,
                    tested: counts.tested(),
                    total: counts.total,
                    survived: counts.missed,
                });
                report.findings.extend(parsed.findings(self));
                let c = &mut report.counts;
                c.total += counts.total;
                c.caught += counts.caught;
                c.missed += counts.missed;
                c.timeout += counts.timeout;
                c.unviable += counts.unviable;
            }
            Err(err) => {
                let why = match result {
                    Ok(out) if !out.success => Self::tail(&out.text),
                    Ok(_) => err,
                    Err(err) => err,
                };
                report.partial.push(format!("{name}: no result: {why}"));
            }
        }
    }

    /// Stryker's `ERROR` lines (a failing first run, no tests found), else the last lines.
    pub(super) fn tail(text: &str) -> String {
        let errors: Vec<&str> = text
            .lines()
            .filter(|l| l.contains(" ERROR "))
            .take(5)
            .collect();
        let lines: Vec<&str> = if errors.is_empty() {
            let mut last: Vec<&str> = text.trim().lines().rev().take(5).collect();
            last.reverse();
            last
        } else {
            errors
        };
        let joined = lines.join("\n");
        // Without the colour codes of Stryker's log.
        let mut out = String::with_capacity(joined.len());
        let mut chars = joined.chars();
        while let Some(c) = chars.next() {
            if c == '\u{1b}' {
                chars.by_ref().find(|c| c.is_ascii_alphabetic());
            } else {
                out.push(c);
            }
        }
        out
    }
}

/// Stryker's JSON report (mutation-testing-report-schema; the fields Connor reads). Paths
/// are relative to the folder Stryker ran in.
#[derive(Debug, Deserialize)]
pub(super) struct StrykerReport {
    pub(super) files: BTreeMap<String, StrykerFile>,
    #[serde(default, rename = "testFiles")]
    pub(super) test_files: BTreeMap<String, StrykerTestFile>,
}

#[derive(Debug, Deserialize)]
pub(super) struct StrykerFile {
    pub(super) mutants: Vec<StrykerMutant>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct StrykerMutant {
    #[serde(rename = "mutatorName")]
    pub(super) mutator: String,
    #[serde(default)]
    pub(super) replacement: Option<String>,
    /// `Killed`, `Survived`, `NoCoverage`, `Timeout`, `CompileError`, `RuntimeError`,
    /// `Ignored`, `Pending`.
    pub(super) status: String,
    pub(super) location: StrykerLocation,
    /// Test ids; absent without coverage data.
    #[serde(default)]
    pub(super) covered_by: Option<Vec<String>>,
    #[serde(default)]
    pub(super) killed_by: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct StrykerLocation {
    pub(super) start: StrykerPosition,
}

/// 1-based.
#[derive(Debug, Deserialize)]
pub(super) struct StrykerPosition {
    pub(super) line: u32,
    pub(super) column: u32,
}

#[derive(Debug, Deserialize)]
pub(super) struct StrykerTestFile {
    pub(super) tests: Vec<StrykerTest>,
}

#[derive(Debug, Deserialize)]
pub(super) struct StrykerTest {
    pub(super) id: String,
    /// The full name: `describe > it`.
    pub(super) name: String,
}

impl StrykerReport {
    pub(super) fn parse(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|err| format!("cannot read the Stryker report: {err}"))
    }

    /// Mutants by outcome. Mutants no test reaches (`NoCoverage`), ignored or not run are
    /// left out: they are not code the `by` tests run.
    pub(super) fn counts(&self) -> MutantCounts {
        let mut out = MutantCounts::default();
        for mutant in self.files.values().flat_map(|f| &f.mutants) {
            match mutant.status.as_str() {
                "Killed" => out.caught += 1,
                "Survived" => out.missed += 1,
                "Timeout" => out.timeout += 1,
                "CompileError" | "RuntimeError" => out.unviable += 1,
                _ => {}
            }
        }
        out.total = out.tested();
        out
    }

    /// The report's test ids of `test` (same file, the full name ends with the title).
    fn ids_of(&self, test: &VitestTest) -> Vec<&str> {
        let suffix = format!(" {}", test.title);
        self.test_files
            .get(&test.file)
            .into_iter()
            .flat_map(|f| &f.tests)
            .filter(|t| t.name == test.title || t.name.ends_with(&suffix))
            .map(|t| t.id.as_str())
            .collect()
    }

    /// C0038 for each mutant in a file a statement's tests import that those tests reach
    /// and none of them kills (it survives, or only another test of the file kills it).
    pub(super) fn findings(&self, run: &VitestRun) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for statement in &run.statements {
            let own: Vec<(&str, &VitestTest)> = statement
                .tests
                .iter()
                .flat_map(|t| self.ids_of(t).into_iter().map(move |id| (id, t)))
                .collect();
            for (file, data) in &self.files {
                if !statement.files.contains(file) {
                    continue;
                }
                for mutant in &data.mutants {
                    if !matches!(mutant.status.as_str(), "Survived" | "Killed") {
                        continue;
                    }
                    let covering: Vec<&VitestTest> = own
                        .iter()
                        .filter(|(id, _)| {
                            mutant
                                .covered_by
                                .as_ref()
                                .is_none_or(|ids| ids.iter().any(|c| c == id))
                        })
                        .map(|(_, t)| *t)
                        .collect();
                    let killed = own
                        .iter()
                        .any(|(id, _)| mutant.killed_by.iter().any(|k| k == id));
                    if covering.is_empty() || killed {
                        continue;
                    }
                    out.push(Self::finding(run, statement, file, mutant, &covering));
                }
            }
        }
        out
    }

    fn finding(
        run: &VitestRun,
        statement: &VitestCover,
        file: &str,
        mutant: &StrykerMutant,
        covering: &[&VitestTest],
    ) -> Diagnostic {
        let repo = |f: &str| {
            if run.dir == "." {
                f.to_string()
            } else {
                format!("{}/{f}", run.dir)
            }
        };
        let mut tests: Vec<String> = covering
            .iter()
            .map(|t| format!("`{} \"{}\"`", repo(&t.file), t.title))
            .collect();
        tests.dedup();
        let verb = if tests.len() == 1 { "passes" } else { "pass" };
        let at = format!(
            "{}:{}:{}",
            repo(file),
            mutant.location.start.line,
            mutant.location.start.column
        );
        let replacement = mutant
            .replacement
            .as_deref()
            .and_then(|r| r.lines().next())
            .map(|r| format!(" -> {}", r.trim()))
            .unwrap_or_default();
        Diagnostic {
            file: ComponentHelpers::rel_file(&statement.folder, SPEC_FILE),
            line: Some(statement.line),
            code: Code::C0038,
            message: format!(
                "`holds \"{}\"`: weak evidence: the mutant `{at}: {}{replacement}` survives; {} still {verb}",
                statement.text,
                mutant.mutator,
                tests.join(", ")
            ),
            help: Some(format!(
                "assert on what the code at `{}:{}` returns or changes, so the test fails for this mutant",
                repo(file),
                mutant.location.start.line
            )),
            component: Some(statement.folder.clone()),
            target: Some(statement.text.clone()),
            stage: Stage::Flows,
        }
    }
}

#[cfg(test)]
#[path = "stryker_test.rs"]
mod tests;
