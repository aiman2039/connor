use super::*;
use crate::check::{Code, Stage};

const VALID: &str = "{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

#[test]
fn gate_state_names_each_off_reason() {
    assert_eq!(GateState::decide(false, true, true), GateState::On);
    assert_eq!(GateState::decide(true, false, false), GateState::OffByEnv);
    assert_eq!(GateState::decide(false, false, true), GateState::Untrusted);
    assert_eq!(
        GateState::decide(false, true, false),
        GateState::NoComponents
    );
    assert_eq!(GateState::On.view().reason, None);
    assert_eq!(
        GateState::Untrusted.view(),
        TurnGateView {
            on: false,
            reason: Some("repo not trusted".to_string()),
        }
    );
}

#[test]
fn only_on_turns_the_gate_on() {
    for value in ["on", " ON\n"] {
        assert!(TurnGateHelpers::turns_on(value), "{value:?}");
    }
    for value in ["", "off", "1", "true"] {
        assert!(!TurnGateHelpers::turns_on(value), "{value:?}");
    }
}

#[test]
fn a_repo_without_components_has_the_gate_off() {
    let repo = crate::scope::TestRepo::new("gate-state");
    // `cargo test` trusts every repo (`.cargo/config.toml`).
    let state = TurnGateHelpers::state(&repo);
    assert!(
        matches!(state, GateState::NoComponents | GateState::OffByEnv),
        "{state:?}"
    );
}

fn finding(code: Code, file: &str, message: &str) -> Diagnostic {
    Diagnostic {
        file: file.into(),
        line: Some(3),
        code,
        message: message.into(),
        help: None,
        component: None,
        target: None,
        stage: Stage::Intent,
    }
}

fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
    let component = |folder: &str| crate::check::Component {
        folder: folder.to_string(),
        meta: None,
        spec: None,
    };
    CheckReport {
        components: vec![component("a"), component("b")],
        diagnostics,
        stopped_at: None,
        index: Vec::new(),
        cycles: Vec::new(),
        claims: Vec::new(),
        exceptions: Vec::new(),
        snapshot: Default::default(),
        coverage: Default::default(),
        not_indexed: Vec::new(),
    }
}

#[test]
fn only_new_errors_in_touched_components_count() {
    let touched = ["a/x.rs".to_string()];
    let known = finding(Code::C0003, "a/old.rs", "old");
    let baseline: BTreeSet<String> = [TurnGateHelpers::key(&known)].into_iter().collect();
    let report = report(vec![
        known,
        finding(Code::C0003, "a/new.rs", "new"),
        finding(Code::C0014, "a/warn.rs", "only a warning"),
        finding(Code::C0003, "b/y.rs", "another component"),
    ]);
    let new = TurnGateHelpers::new_findings(report, &touched, Some(&baseline));
    assert_eq!(new, ["error[C0003] a/new.rs:3: new"]);
}

#[test]
fn a_failing_evidence_test_is_always_new() {
    // The baseline check runs no tests, so a C0032 is never in it.
    let touched = ["a/x.rs".to_string()];
    let failing = finding(Code::C0032, "a/.connor.md", "the test `a::t` fails");
    let new =
        TurnGateHelpers::new_findings(report(vec![failing]), &touched, Some(&BTreeSet::new()));
    assert_eq!(new, ["error[C0032] a/.connor.md:3: the test `a::t` fails"]);
}

#[test]
fn without_a_baseline_every_finding_is_new() {
    let touched = ["a/x.rs".to_string()];
    let report = report(vec![finding(Code::C0003, "a/old.rs", "old")]);
    assert_eq!(
        TurnGateHelpers::new_findings(report, &touched, None).len(),
        1
    );
}

#[test]
fn a_check_that_cannot_run_is_unverified_not_a_pass() {
    let root = crate::scope::TestRepo::new("gate");
    std::fs::write(root.join(".connor.jsonc"), VALID).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    let verdict = TurnGateHelpers::evaluate(GateInput {
        workspace_root: root.to_path_buf(),
        scip: ScipIndex::without_indexers(),
        touched: vec!["x.rs".to_string()],
        baseline: None,
    });
    assert!(
        matches!(&verdict, GateVerdict::Unverified(reason) if reason.contains("could not run")),
        "{verdict:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn code_that_was_not_indexed_is_unverified_not_a_pass() {
    if which::which("scip-typescript").is_ok() {
        crate::scope::test_skip::skipped("scip-typescript is on PATH");
        return;
    }
    // A TypeScript project with `node_modules` but no `scip-typescript`.
    let root = crate::scope::TestRepo::new("gate-unindexed");
    for (path, body) in [
        (".connor.jsonc", VALID),
        ("web/.connor.jsonc", VALID),
        ("web/package.json", "{}"),
        ("web/tsconfig.json", "{}"),
        ("web/node_modules/.keep", ""),
        ("web/src/a.ts", "export const a = 1;\n"),
    ] {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), body).unwrap();
    }
    let verdict = TurnGateHelpers::evaluate(GateInput {
        workspace_root: root.to_path_buf(),
        scip: ScipIndex::new(),
        touched: vec!["web/src/a.ts".to_string()],
        baseline: None,
    });
    assert!(
        matches!(&verdict, GateVerdict::Unverified(reason) if reason.contains("not indexed")),
        "{verdict:?}"
    );
}
