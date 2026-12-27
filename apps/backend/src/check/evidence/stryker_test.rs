//! Tests of the Vitest side of `connor check --mutants` (a `_test` file: not counted as
//! owned code by C0014).

use std::sync::Arc;

use super::*;
use crate::check::{EvidenceRunner, RunOutput};
use crate::scip::ScipRef;
use crate::spec::Holds;

/// Real `mutation.json` of StrykerJS 10.1.1 with vitest 5.1 (trimmed: no sources, config,
/// durations) for `src/math.ts`: `add` (lines 1-3) and `isBig` (lines 5-7), tested by
/// `math > adds one` (asserts), `math > flags big values` (asserts nothing) and
/// `math > other check` (asserts `isBig(300)`).
const REPORT: &str = include_str!("stryker_report.json");

fn by(title: &str) -> VitestTest {
    VitestTest {
        file: "src/math.test.ts".to_string(),
        title: title.to_string(),
    }
}

fn run_of(statements: Vec<(&str, usize, VitestTest)>) -> VitestRun {
    VitestRun {
        dir: "web".to_string(),
        mutate: BTreeSet::from(["src/math.ts".to_string()]),
        test_files: BTreeSet::from(["src/math.test.ts".to_string()]),
        statements: statements
            .into_iter()
            .map(|(text, line, test)| VitestCover {
                folder: "web".to_string(),
                text: text.to_string(),
                line,
                files: BTreeSet::from(["src/math.ts".to_string()]),
                tests: vec![test],
            })
            .collect(),
    }
}

#[test]
fn the_report_is_parsed_and_each_unkilled_mutant_names_the_claim_and_test() {
    let report = StrykerReport::parse(REPORT).unwrap();
    assert_eq!(
        report.counts(),
        MutantCounts {
            total: 7,
            caught: 5,
            missed: 2,
            timeout: 0,
            unviable: 0,
        }
    );
    let run = run_of(vec![
        ("Adds one", 3, by("adds one")),
        ("Flags big values", 5, by("flags big values")),
    ]);
    let found = report.findings(&run);
    let messages: Vec<&str> = found.iter().map(|d| d.message.as_str()).collect();
    // Every mutant of `isBig`: two survive, three are killed only by `other check`.
    assert_eq!(found.len(), 5, "{messages:#?}");
    assert!(found.iter().all(|d| d.code == Code::C0038
        && d.code.is_warning()
        && d.file == "web/.connor.md"
        && d.line == Some(5)
        && d.target.as_deref() == Some("Flags big values")));
    assert!(
        messages.contains(
            &"`holds \"Flags big values\"`: weak evidence: the mutant `web/src/math.ts:6:10: ConditionalExpression -> true` survives; `web/src/math.test.ts \"flags big values\"` still passes"
        ),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("x >= 100")),
        "{messages:#?}"
    );
    // A statement whose own test kills every mutant it reaches has no finding.
    let strong = run_of(vec![("Adds one", 3, by("adds one"))]);
    assert!(report.findings(&strong).is_empty());
    // The test that kills the `isBig` mutants is strong evidence too.
    let other = run_of(vec![("Big is big", 7, by("other check"))]);
    let weak: Vec<String> = report
        .findings(&other)
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert_eq!(weak.len(), 2, "{weak:#?}");
    assert!(weak.iter().all(|m| m.contains("survives")), "{weak:#?}");
    assert!(StrykerReport::parse("{\"files\": {}}").is_ok());
    assert!(StrykerReport::parse("{\"files\": ").is_err());
}

#[test]
fn a_missing_stryker_is_not_checked_and_nothing_is_fetched() {
    let repo = crate::scope::TestRepo::new("stryker-none");
    let bin = repo.join("web/node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    let dirs = StrykerTool::search_dirs(&repo, "web");
    assert_eq!(dirs[0], bin);
    assert_eq!(dirs[1], repo.join("node_modules/.bin"));
    assert_eq!(StrykerTool::find(&dirs[..2]), None);
    let why = StrykerTool::gate(None, "web").unwrap_err();
    assert!(why.contains("`stryker`"), "{why}");
    assert!(why.contains(STRYKER_INSTALL), "{why}");
    // `stryker` without the vitest runner next to it does not count.
    let name = if cfg!(windows) {
        "stryker.cmd"
    } else {
        "stryker"
    };
    std::fs::write(bin.join(name), "").unwrap();
    assert_eq!(StrykerTool::find(&dirs[..2]), None);
    let runner = repo.join("web/node_modules/@stryker-mutator/vitest-runner");
    std::fs::create_dir_all(&runner).unwrap();
    std::fs::write(runner.join("package.json"), "{}").unwrap();
    assert_eq!(StrykerTool::find(&dirs[..2]), Some(bin.join(name)));
    // One on `PATH` (not in a `node_modules/.bin`) counts as is.
    let global = repo.join("global");
    std::fs::create_dir_all(&global).unwrap();
    std::fs::write(global.join(name), "").unwrap();
    assert_eq!(
        StrykerTool::find(std::slice::from_ref(&global)),
        Some(global.join(name))
    );
}

#[test]
fn an_untrusted_repo_runs_no_stryker() {
    let repo = crate::scope::TestRepo::new("stryker-untrusted");
    let why = super::super::mutants::MutantsTool::trusted(false, &repo).unwrap_err();
    assert!(why.contains("is not trusted"), "{why}");
}

fn reference(from: &str, to: &str) -> ScipRef {
    ScipRef {
        from_id: None,
        to_id: format!("{to}#x"),
        from_file: from.to_string(),
        to_file: to.to_string(),
        line: 1,
        callee_name: "x".to_string(),
        callee_signature: String::new(),
        callee_kind: "function".to_string(),
        callee_callable: true,
        from_test: true,
    }
}

#[test]
fn only_the_component_files_the_by_tests_import_are_mutated_and_only_their_files_run() {
    let test = "web/src/math.test.ts";
    let graph = ScipGraph {
        refs: vec![
            reference(test, "web/src/math.ts"),
            reference(test, "web/src/format.tsx"),
            reference(test, "web/src/helpers.test.ts"),
            reference(test, "web/src/types.d.ts"),
            reference(test, "web/src/style.css"),
            reference(test, "web/lib/util.ts"),
            reference(test, "shared/x.ts"),
            reference(test, test),
            reference("web/src/other.test.ts", "web/src/other.ts"),
        ],
        ..ScipGraph::default()
    };
    let folders = ["web", "web/lib", "shared"];
    assert_eq!(
        VitestRun::imported(&graph, &folders, "web", "web", test),
        BTreeSet::from(["src/format.tsx".to_string(), "src/math.ts".to_string()])
    );
    let holds = Holds {
        text: "Math works".to_string(),
        by: Vec::new(),
        line: 4,
    };
    let mut runs = BTreeMap::new();
    let tests = [VitestBy {
        dir: "web",
        file: "src/math.test.ts",
        title: "flags big values",
        repo_file: test,
    }];
    assert!(VitestRun::add(
        &mut runs,
        &graph,
        &folders,
        ("web", &holds),
        &tests
    ));
    // A test that imports nothing of the component adds no run.
    let shared = Holds {
        text: "Shared".to_string(),
        by: Vec::new(),
        line: 1,
    };
    assert!(!VitestRun::add(
        &mut runs,
        &graph,
        &folders,
        ("shared", &shared),
        &tests
    ));
    let run = &runs["web"];
    assert_eq!(
        run.test_files,
        BTreeSet::from(["src/math.test.ts".to_string()])
    );
    assert_eq!(run.statements.len(), 1);
    // The config names only those files; everything Stryker writes is in `out_dir`.
    let out = Path::new("/tmp/connor-stryker-1-web");
    let config = run.config(out);
    assert_eq!(
        config["mutate"],
        serde_json::json!(["src/format.tsx", "src/math.ts"])
    );
    assert_eq!(config["testFiles"], serde_json::json!(["src/math.test.ts"]));
    assert_eq!(config["inPlace"], serde_json::Value::Null);
    for key in [
        "/jsonReporter/fileName",
        "/tempDirName",
        "/vitest/configFile",
    ] {
        let path = config.pointer(key).and_then(|v| v.as_str()).unwrap();
        assert!(Path::new(path).starts_with(out), "{key}: {path}");
    }
    assert_eq!(config["reporters"], serde_json::json!(["json"]));
    assert_eq!(config["disableBail"], serde_json::json!(true));
    let wrapper = VitestRun::vitest_config(out);
    assert!(
        wrapper.contains("cacheDir: \"/tmp/connor-stryker-1-web/vite-cache\""),
        "{wrapper}"
    );
}

/// Runs the command directly (the CLI passes the sandboxed runner).
struct Direct;

impl EvidenceRunner for Direct {
    fn run(&self, argv: &[String], cwd: &Path, _timeout: Duration) -> Result<RunOutput, String> {
        let (program, args) = argv.split_first().ok_or("empty argv")?;
        let out = std::process::Command::new(program)
            .args(args)
            .current_dir(cwd)
            .output()
            .map_err(|err| err.to_string())?;
        Ok(RunOutput {
            success: out.status.success(),
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        })
    }
}

/// The folder whose `node_modules` has Stryker, its vitest runner and vitest
/// (docs/check.md, "The real Stryker test").
const TOOLS_ENV: &str = "CONNOR_TEST_STRYKER_DIR";

/// A real Stryker run with the tools of `CONNOR_TEST_STRYKER_DIR`. Skipped when it is not
/// set; set without the tools in it is a failure, so the test cannot skip by mistake.
#[test]
fn real_stryker_names_the_vitest_test_that_misses_a_mutant() {
    let Some(tools) = std::env::var_os(TOOLS_ENV).filter(|dir| !dir.is_empty()) else {
        crate::scope::test_skip::opt_in(&format!(
            "{TOOLS_ENV} is not set (docs/check.md says how to install the tools)"
        ));
        return;
    };
    let modules = Path::new(&tools)
        .canonicalize()
        .unwrap_or_else(|err| panic!("{TOOLS_ENV}={}: {err}", tools.display()))
        .join("node_modules");
    let tool = StrykerTool::find(&[modules.join(".bin")])
        .unwrap_or_else(|| panic!("no stryker with its vitest runner in {}", modules.display()));
    assert!(
        modules.join("vitest/package.json").is_file(),
        "no vitest in {}",
        modules.display()
    );
    let repo = crate::scope::TestRepo::new("stryker-real");
    let files = [
        (
            "web/package.json",
            "{ \"name\": \"web\", \"private\": true, \"type\": \"module\" }",
        ),
        (
            "web/src/math.ts",
            "export function add(x: number): number {\n  return x + 1;\n}\n\nexport function isBig(x: number): boolean {\n  return x > 100;\n}\n",
        ),
        (
            "web/src/math.test.ts",
            "import { describe, expect, it } from 'vitest';\nimport { add, isBig } from './math';\n\ndescribe('math', () => {\n  it('adds one', () => {\n    expect(add(1)).toBe(2);\n  });\n\n  it('flags big values', () => {\n    isBig(3);\n  });\n});\n",
        ),
    ];
    for (path, content) in files {
        let path = repo.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&modules, repo.join("web/node_modules")).unwrap();
    let source = std::fs::read_to_string(repo.join("web/src/math.ts")).unwrap();
    let run = VitestRun {
        dir: "web".to_string(),
        mutate: BTreeSet::from(["src/math.ts".to_string()]),
        test_files: BTreeSet::from(["src/math.test.ts".to_string()]),
        statements: vec![VitestCover {
            folder: "web".to_string(),
            text: "Flags big values".to_string(),
            line: 5,
            files: BTreeSet::from(["src/math.ts".to_string()]),
            tests: vec![by("flags big values")],
        }],
    };
    let mut report = MutantsReport::default();
    run.execute(
        &MutantsRequest {
            workspace_root: &repo,
            scip: &crate::scip::ScipIndex::new(),
            component: Some("web"),
            runner: Arc::new(Direct),
            limit: Duration::from_mins(10),
            progress: &|_| {},
        },
        &tool,
        Duration::from_mins(10),
        &mut report,
    );
    assert!(report.partial.is_empty(), "{report:?}");
    assert!(
        report.counts.caught > 0 && report.counts.missed > 0,
        "{report:?}"
    );
    assert!(!report.findings.is_empty(), "{report:?}");
    for finding in &report.findings {
        // Only `isBig` (lines 5-7): `add` is caught by its own test.
        assert!(
            ["5", "6", "7"]
                .iter()
                .any(|l| finding.message.contains(&format!("web/src/math.ts:{l}:"))),
            "{finding:?}"
        );
        assert!(
            finding
                .message
                .contains("`web/src/math.test.ts \"flags big values\"` still passes"),
            "{finding:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(repo.join("web/src/math.ts")).unwrap(),
        source,
        "the checkout is not mutated"
    );
    let left: Vec<_> = std::fs::read_dir(repo.join("web"))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name()))
        .collect();
    assert_eq!(left.len(), 3, "nothing is written in the project: {left:?}");
}

#[test]
fn a_failed_run_shows_strykers_error_lines() {
    let out = "\u{1b}[32m08:11 INFO DryRunExecutor\u{1b}[39m No tests were found\n\u{1b}[91m08:11 (1) ERROR Stryker\u{1b}[39m No tests were executed.\nfile:///x.js:47\n    at y\nNode.js v26";
    assert_eq!(
        VitestRun::tail(out),
        "08:11 (1) ERROR Stryker No tests were executed."
    );
    assert_eq!(VitestRun::tail("a\nb"), "a\nb");
}
