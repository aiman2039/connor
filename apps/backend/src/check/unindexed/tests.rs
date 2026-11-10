use super::*;
use crate::scip::MissingIndex;

fn missing() -> Vec<NotIndexed> {
    let graph = ScipGraph {
        not_indexed: vec![MissingIndex {
            indexer: "ts web".to_string(),
            reason: "scip-typescript not found for `web`".to_string(),
            fix: MissingFix::default(),
            folders: vec!["web/src".to_string(), "web/src/ui".to_string()],
        }],
        ..ScipGraph::default()
    };
    UnindexedHelpers::of(&graph, &[".", "web", "web/src/ui", "lib"])
}

fn finding(code: Code, component: &str, stage: Stage) -> Diagnostic {
    Diagnostic {
        file: format!("{component}/.connor.md"),
        line: Some(1),
        code,
        message: String::new(),
        help: None,
        component: Some(component.to_string()),
        target: Some("lib".to_string()),
        stage,
    }
}

#[test]
fn missing_code_maps_to_its_deepest_components() {
    let list = missing();
    assert_eq!(list[0].components, ["web", "web/src/ui"]);
    assert_eq!(
        UnindexedHelpers::components(&list),
        BTreeSet::from(["web".to_string(), "web/src/ui".to_string()])
    );
}

#[test]
fn only_absence_findings_of_not_indexed_components_are_left_out() {
    let affected = UnindexedHelpers::components(&missing());
    let deps = Stage::Dependencies;
    assert!(UnindexedHelpers::unverifiable(
        &finding(Code::C0005, "web", deps),
        &affected
    ));
    assert!(UnindexedHelpers::unverifiable(
        &finding(Code::C0007, "web", deps),
        &affected
    ));
    // A use the index did see is real.
    assert!(!UnindexedHelpers::unverifiable(
        &finding(Code::C0004, "web", deps),
        &affected
    ));
    // An indexed component keeps its findings; so does the intent stage.
    assert!(!UnindexedHelpers::unverifiable(
        &finding(Code::C0005, "lib", deps),
        &BTreeSet::new()
    ));
    assert!(!UnindexedHelpers::unverifiable(
        &finding(Code::C0007, "web", Stage::Intent),
        &affected
    ));
}

#[test]
fn rules_of_not_indexed_components_are_unchecked_not_proven() {
    let claim = |kind, verdict| Claim {
        id: "x".to_string(),
        component: "web".to_string(),
        kind,
        file: "web/.connor.md".to_string(),
        line: Some(3),
        from: "web".to_string(),
        to: "lib".to_string(),
        label: "uses lib".to_string(),
        group: None,
        verdict,
        detail: None,
        witness: Vec::new(),
        direct: false,
        tier: None,
    };
    let mut claims = vec![
        claim(ClaimKind::Uses, Verdict::Proven),
        claim(ClaimKind::Never, Verdict::Proven),
        claim(ClaimKind::Uses, Verdict::Open),
        claim(ClaimKind::Never, Verdict::Violated),
        claim(ClaimKind::Holds, Verdict::Proven),
    ];
    UnindexedHelpers::mark_claims(&mut claims, &missing());
    let names: Vec<&str> = claims.iter().map(|c| c.verdict.name()).collect();
    assert_eq!(
        names,
        ["unchecked", "unchecked", "unchecked", "violated", "proven"]
    );
    let Verdict::Unchecked { why } = &claims[0].verdict else {
        unreachable!()
    };
    assert!(why.contains("not indexed"), "{why}");
}

/// A repo whose TypeScript project `web` has `node_modules` but no `scip-typescript`.
fn ts_repo_without_indexer(tag: &str) -> Option<crate::scope::TestRepo> {
    if which::which("scip-typescript").is_ok() {
        crate::scope::test_skip::skipped("scip-typescript is on PATH");
        return None;
    }
    let dir = crate::scope::TestRepo::new(tag);
    let valid = "{ \"title\": \"T\", \"oneLiner\": \"O\" }";
    for (path, body) in [
        (".connor.jsonc", valid),
        (
            "web/.connor.jsonc",
            "{ \"title\": \"W\", \"oneLiner\": \"w\", \"declaredDeps\": [\"lib\"] }",
        ),
        ("web/package.json", "{}"),
        ("web/tsconfig.json", "{}"),
        ("web/node_modules/.keep", ""),
        ("web/src/a.ts", "export const a = 1;\n"),
        ("lib/.connor.jsonc", valid),
        ("lib/README.md", "lib\n"),
    ] {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    Some(dir)
}

#[test]
fn a_missing_ts_indexer_runs_the_check_with_its_rules_unchecked() {
    let Some(dir) = ts_repo_without_indexer("unindexed-check") else {
        return;
    };
    let report = crate::check::CheckHelpers::run(
        &dir,
        &crate::scip::ScipIndex::new(),
        crate::check::CheckMode::AllStages,
    )
    .unwrap();
    assert!(report.unverified());
    assert_eq!(report.not_indexed.len(), 1, "{:?}", report.not_indexed);
    assert_eq!(report.not_indexed[0].indexer, "ts web");
    assert_eq!(report.not_indexed[0].components, ["web"]);
    assert_eq!(
        report.not_indexed[0].describe(),
        "scip-typescript not found for web; install: npm install -g @sourcegraph/scip-typescript \
         | cd web && npm install --save-dev @sourcegraph/scip-typescript"
    );
    assert!(report.not_indexed[0].fix.fetchable);
    assert!(
        !report.diagnostics.iter().any(|d| d.code == Code::C0005),
        "{:?}",
        report.diagnostics
    );
    let uses = report
        .claims
        .iter()
        .find(|c| c.kind == ClaimKind::Uses && c.component == "web")
        .unwrap();
    assert_eq!(uses.verdict.name(), "unchecked", "{uses:?}");
}
