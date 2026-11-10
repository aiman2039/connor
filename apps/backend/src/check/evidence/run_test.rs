use std::sync::Mutex;

use super::*;
use crate::spec::SpecParser;

/// Answers `cargo test` / `vitest` runs from a script and records each argv.
struct Scripted {
    calls: Mutex<Vec<Vec<String>>>,
    answer: fn(&[String]) -> RunOutput,
}

impl EvidenceRunner for Scripted {
    fn run(&self, argv: &[String], _cwd: &Path, _timeout: Duration) -> Result<RunOutput, String> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(argv.to_vec());
        }
        Ok((self.answer)(argv))
    }
}

fn component(folder: &str, dsl: &str) -> Component {
    Component {
        folder: folder.to_string(),
        meta: Some(crate::scope::ConnorFolderMeta::default()),
        spec: Some(SpecParser::parse_dsl(dsl, folder).unwrap()),
    }
}

fn rust(path: &str) -> TestTarget {
    TestTarget::Rust {
        package: "a".to_string(),
        path: path.to_string(),
    }
}

#[test]
fn rust_targets_come_from_the_scip_symbol() {
    assert_eq!(
        TestTarget::rust("rust-analyzer cargo connor-backend 0.1.0 agent/toolbox/tests/rejects().")
            .unwrap(),
        TestTarget::Rust {
            package: "connor-backend".to_string(),
            path: "agent::toolbox::tests::rejects".to_string(),
        }
    );
    assert_eq!(TestTarget::rust("local 3"), None);
}

#[test]
fn vitest_runs_from_the_package_folder() {
    let dir = crate::scope::TestRepo::new("evidence-vitest");
    std::fs::create_dir_all(dir.join("web/src/a")).unwrap();
    std::fs::write(dir.join("web/package.json"), "{}").unwrap();
    assert_eq!(
        TestTarget::vitest(&dir, "web/src/a/x.test.ts", "draws"),
        TestTarget::Vitest {
            dir: "web".to_string(),
            file: "src/a/x.test.ts".to_string(),
            title: "draws".to_string(),
        }
    );
    assert_eq!(Runs::title_pattern("a (b).c"), "a \\(b\\)\\.c$");
    // The sandbox keeps `node_modules` read-only: no bundled config file, no result cache.
    let argv = Runs::vitest_argv("src/a/x.test.ts", "draws");
    assert_eq!(
        argv[2..].join(" "),
        "run --configLoader runner --no-cache --no-fsModuleCache src/a/x.test.ts -t draws$"
    );
}

#[test]
fn rust_results_are_read_per_test() {
    let text = "running 2 tests\ntest a::tests::ok ... ok\ntest a::tests::bad ... FAILED\n\nfailures:\n\n---- a::tests::bad stdout ----\nassertion failed: x\n\nfailures:\n    a::tests::bad\n";
    assert_eq!(Runs::rust_result(text, "a::tests::ok"), TestResult::Passed);
    match Runs::rust_result(text, "a::tests::bad") {
        TestResult::Failed(tail) => assert!(tail.contains("assertion failed: x"), "{tail}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        Runs::rust_result("error: could not compile", "a::tests::ok"),
        TestResult::Failed(tail) if tail.contains("did not run")
    ));
}

fn pass_only_ok(argv: &[String]) -> RunOutput {
    let mut text = String::new();
    for path in argv.iter().skip(6) {
        let state = if path.ends_with("bad") {
            "FAILED"
        } else {
            "ok"
        };
        text.push_str(&format!("test {path} ... {state}\n"));
    }
    RunOutput {
        success: false,
        text,
    }
}

#[test]
fn verdicts_come_from_results_and_passes_are_cached_by_key() {
    let dir = crate::scope::TestRepo::new("evidence-run");
    std::fs::create_dir_all(dir.join("a/src")).unwrap();
    std::fs::write(dir.join("a/src/lib.rs"), "pub fn f() {}\n").unwrap();
    let components = [component(
        "a",
        "component a\nholds \"good\"\n  by a.tests::good\nholds \"bad\"\n  by a.tests::good\n  by a.tests::bad\n",
    )];
    let targets = Targets::from([
        (
            ClaimIds::statement("a", "good"),
            vec![(3, rust("a::tests::good"))],
        ),
        (
            ClaimIds::statement("a", "bad"),
            vec![(5, rust("a::tests::good")), (6, rust("a::tests::bad"))],
        ),
    ]);
    let runner = Arc::new(Scripted {
        calls: Mutex::new(Vec::new()),
        answer: pass_only_ok,
    });
    let run = |mode: &EvidenceMode| {
        EvidenceHelpers::run(&EvidenceRun {
            workspace_root: &dir,
            components: &components,
            edges: &[],
            targets: &targets,
            mode,
        })
    };
    let cached = run(&EvidenceMode::Cached);
    assert!(cached.proven.is_empty());
    assert_eq!(
        cached
            .not_run
            .get(&ClaimIds::statement("a", "good"))
            .map(String::as_str),
        Some("evidence not run")
    );
    let mode = EvidenceMode::Run {
        runner: runner.clone(),
        only: None,
    };
    let ran = run(&mode);
    assert!(ran.proven.contains(&ClaimIds::statement("a", "good")));
    assert_eq!(ran.findings.len(), 1);
    assert_eq!(
        (ran.findings[0].code, ran.findings[0].line),
        (Code::C0032, Some(6))
    );
    let calls = runner.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one cargo run per package: {calls:?}");
    assert_eq!(
        calls[0][..6],
        ["cargo", "test", "-p", "a", "--", "--exact"].map(String::from)
    );
    // The pass is cached: a plain check now proves `good`, and a second run only
    // runs the failed test again.
    assert!(
        run(&EvidenceMode::Cached)
            .proven
            .contains(&ClaimIds::statement("a", "good"))
    );
    run(&mode);
    assert_eq!(
        runner.calls.lock().unwrap()[1][6..],
        ["a::tests::bad".to_string()]
    );
    // A source change in the component changes the key: the pass no longer counts.
    std::fs::write(dir.join("a/src/lib.rs"), "pub fn f() { }\n").unwrap();
    assert!(run(&EvidenceMode::Cached).proven.is_empty());
}

#[test]
fn kani_harnesses_run_with_cargo_kani_or_stay_unchecked_without_it() {
    let dir = crate::scope::TestRepo::new("evidence-kani");
    let kani = TestTarget::Kani {
        dir: "a".to_string(),
        harness: "proofs::no_overflow".to_string(),
    };
    let runner = Scripted {
        calls: Mutex::new(Vec::new()),
        answer: |argv| RunOutput {
            success: argv.iter().any(|a| a == "proofs::no_overflow"),
            text: "VERIFICATION:- SUCCESSFUL".to_string(),
        },
    };
    let ran = Runs::execute(&dir, &runner, &[&kani], None);
    assert_eq!(ran, [(&kani, TestResult::Passed)]);
    assert_eq!(
        runner.calls.lock().unwrap()[0].join(" "),
        "cargo kani --harness proofs::no_overflow"
    );
    // #633: a missing `cargo-kani` is not a failure; nothing runs.
    let why = "evidence not run: cargo-kani is not installed".to_string();
    let ran = Runs::execute(&dir, &runner, &[&kani], Some(why.clone()));
    assert_eq!(ran, [(&kani, TestResult::NotRun(why))]);
    assert_eq!(runner.calls.lock().unwrap().len(), 1);
    assert_eq!(
        Runs::kani_missing(&[&rust("a::t")]),
        None,
        "no harness, no lookup"
    );
    assert_eq!(kani.text(), "kani proofs::no_overflow");
}
