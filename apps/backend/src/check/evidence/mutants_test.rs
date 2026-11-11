//! Tests of `connor check --mutants` (a `_test` file: not counted as owned code by C0014).

use super::*;
use crate::check::RunOutput;

/// Real `outcomes.json` of `cargo-mutants` 27.1 (trimmed to four outcomes) for
/// `a/src/lib.rs`: `add` (lines 1-3) is caught, `is_big` (lines 5-7) survives twice.
const OUTCOMES: &str = include_str!("mutants_outcomes.json");

fn covered(file: &str, line: u32, name: &str, test: &str) -> Covered {
    Covered {
        file: file.to_string(),
        line,
        name: name.to_string(),
        tests: vec![test.to_string()],
    }
}

fn run_of(covered: Vec<Covered>) -> PackageRun {
    PackageRun {
        package: "a".to_string(),
        files: covered.iter().map(|c| c.file.clone()).collect(),
        names: covered.iter().map(|c| c.name.clone()).collect(),
        tests: covered.iter().flat_map(|c| c.tests.clone()).collect(),
        statements: vec![StatementCover {
            folder: "a".to_string(),
            text: "Flags big values".to_string(),
            line: 3,
            covered,
        }],
    }
}

#[test]
fn outcomes_are_parsed_and_each_survivor_names_the_claim_and_test() {
    let outcomes = MutantOutcomes::parse(OUTCOMES).unwrap();
    assert_eq!(
        outcomes.counts(),
        MutantCounts {
            total: 4,
            caught: 1,
            missed: 2,
            timeout: 0,
            unviable: 0,
        }
    );
    assert!(!outcomes.baseline_failed());
    let run = run_of(vec![
        covered("a/src/lib.rs", 1, "add", "tests::adds_one"),
        covered("a/src/lib.rs", 5, "is_big", "tests::weak"),
    ]);
    let found = outcomes.findings(&run);
    let messages: Vec<&str> = found.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(found.len(), 2, "{messages:?}");
    assert!(found.iter().all(|d| d.code == Code::C0038
        && d.code.is_warning()
        && d.file == "a/.connor.md"
        && d.line == Some(3)
        && d.target.as_deref() == Some("Flags big values")));
    assert_eq!(
        messages[0],
        "`holds \"Flags big values\"`: weak evidence: the mutant `a/src/lib.rs:6:5: replace is_big -> bool with true` survives; `tests::weak` still passes"
    );
    assert!(
        messages[1].contains("replace > with < in is_big"),
        "{messages:?}"
    );
    // A survivor in a function no statement covers is not reported.
    let only_add = run_of(vec![covered("a/src/lib.rs", 1, "add", "tests::adds_one")]);
    assert!(outcomes.findings(&only_add).is_empty());
    // A partial file (the run stopped early) parses; a broken one is an error.
    assert!(MutantOutcomes::parse("{\"outcomes\": []}").is_ok());
    assert!(MutantOutcomes::parse("{\"outcomes\": [").is_err());
}

#[test]
fn a_failing_baseline_is_named() {
    let text = OUTCOMES.replacen("\"summary\": \"Success\"", "\"summary\": \"Failure\"", 1);
    assert!(MutantOutcomes::parse(&text).unwrap().baseline_failed());
}

#[test]
fn a_missing_cargo_mutants_is_not_checked_and_nothing_is_fetched() {
    let empty = crate::scope::TestRepo::new("mutants-none");
    assert_eq!(MutantsTool::find(&[empty.to_path_buf()]), None);
    let why = MutantsTool::gate(true, None, &empty).unwrap_err();
    assert!(why.contains("`cargo-mutants` is not installed"), "{why}");
    assert!(why.contains(MUTANTS_INSTALL), "{why}");
    let program = empty.join(format!("cargo-mutants{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&program, "").unwrap();
    assert_eq!(
        MutantsTool::find(&[empty.join("nothing"), empty.to_path_buf()]),
        Some(program.clone())
    );
    assert_eq!(
        MutantsTool::gate(true, Some(program.clone()), &empty),
        Ok(program)
    );
}

#[test]
fn an_untrusted_repo_runs_nothing() {
    let dir = crate::scope::TestRepo::new("mutants-untrusted");
    let why = MutantsTool::gate(false, Some(dir.join("cargo-mutants")), &dir).unwrap_err();
    assert!(why.contains("is not trusted"), "{why}");
}

#[test]
fn the_run_mutates_only_the_covered_functions_and_runs_only_the_by_tests() {
    let mut run = run_of(vec![
        covered("a/src/lib.rs", 5, "is_big", "tests::weak"),
        covered("a/src/more.rs", 2, "Store::put", "tests::puts"),
    ]);
    run.package = "a-crate".to_string();
    let argv = run.argv(Path::new("/bin/cargo-mutants"), Path::new("/tmp/out"));
    assert_eq!(
        argv.join(" "),
        "/bin/cargo-mutants mutants --colors never -p a-crate -o /tmp/out -f a/src/lib.rs -f a/src/more.rs -F \\b(Store::put|is_big)\\b -- -- --exact tests::puts tests::weak"
    );
    assert!(!argv.iter().any(|a| a == "--in-place"));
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

#[test]
fn real_index_mutants_name_the_test_that_misses_a_mutant() {
    let installed = |program: &str| {
        std::process::Command::new(program)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if !installed("rust-analyzer") {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    if MutantsTool::find(&MutantsTool::search_dirs()).is_none() {
        crate::scope::test_skip::skipped("cargo-mutants not installed");
        return;
    }
    let dir = crate::scope::TestRepo::new("mutants-real");
    let files = [
        (".connor.jsonc", "{ \"title\": \"R\", \"oneLiner\": \"O\" }"),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\"]\nresolver = \"2\"\n",
        ),
        (
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
        ),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "a/src/lib.rs",
            "pub fn add(x: u8) -> u8 {\n    x + 1\n}\n\npub fn is_big(x: u8) -> bool {\n    x > 100\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds_one() {\n        assert_eq!(super::add(1), 2);\n    }\n\n    #[test]\n    fn weak() {\n        let _ = super::is_big(3);\n    }\n}\n",
        ),
        (
            "a/.connor.md",
            "```connor\ncomponent a\nholds \"Adds one\"\n  by a.tests::adds_one\nholds \"Flags big values\"\n  by a.tests::weak\n```\n",
        ),
    ];
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let source = std::fs::read_to_string(dir.join("a/src/lib.rs")).unwrap();
    let report = MutantsHelpers::run(&MutantsRequest {
        workspace_root: &dir,
        scip: &ScipIndex::new(),
        component: Some("a"),
        runner: Arc::new(Direct),
        limit: Duration::from_mins(10),
        progress: &|_| {},
    })
    .unwrap();
    assert_eq!(report.not_checked, None, "{report:?}");
    assert!(report.partial.is_empty(), "{report:?}");
    assert!(
        report.counts.caught > 0 && report.counts.missed > 0,
        "{report:?}"
    );
    assert!(!report.findings.is_empty(), "{report:?}");
    for finding in &report.findings {
        assert_eq!(finding.line, Some(5), "{finding:?}");
        assert!(finding.message.contains("is_big"), "{finding:?}");
        assert!(
            finding.message.contains("`tests::weak` still passes"),
            "{finding:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(dir.join("a/src/lib.rs")).unwrap(),
        source,
        "the checkout is not mutated"
    );
    assert!(!dir.join("mutants.out").exists());
}
