use super::*;
use crate::spec::SpecParser;

fn component(folder: &str, dsl: &str) -> Component {
    Component {
        folder: folder.to_string(),
        meta: Some(crate::scope::ConnorFolderMeta::default()),
        spec: Some(SpecParser::parse_dsl(dsl, folder).unwrap()),
    }
}

fn rule<'a>(rules: &'a [RuleCoverage], name: &str) -> &'a RuleCoverage {
    rules.iter().find(|r| r.rule == name).unwrap()
}

fn empty() -> Baseline {
    Baseline {
        version: 1,
        findings: BTreeMap::new(),
    }
}

#[test]
fn without_require_lines_gaps_are_counted_not_reported() {
    let components = [
        component(".", "component ."),
        component("a", "component a\nuses b"),
        component("b", "component b\nnever effect net\neffects none"),
    ];
    let mut rules = CoverageHelpers::components(&components);
    let boundary = rule(&rules, "boundary");
    assert_eq!((boundary.covered, boundary.total), (1, 2));
    assert!(!boundary.required);
    assert_eq!(boundary.gaps[0].component, "a");
    let expose = rule(&rules, "expose");
    assert_eq!((expose.covered, expose.total), (0, 1), "only `b` is used");
    assert!(CoverageHelpers::findings(&mut rules, &empty()).is_empty());
}

#[test]
fn expose_is_asked_only_of_components_used_from_outside_their_family() {
    let components = [
        component(".", "component ."),
        component("a", "component a\nuses a/b"),
        component("a/b", "component a/b\nuses a"),
        component("a/b/c", "component a/b/c\nuses a/b"),
        component("d", "component d\nuses a/b/c"),
    ];
    let rules = CoverageHelpers::components(&components);
    let expose = rule(&rules, "expose");
    assert_eq!(
        expose.totals.keys().collect::<Vec<_>>(),
        ["a/b/c"],
        "uses from a descendant or an ancestor are inside the component: no `expose` limits them"
    );
}

#[test]
fn a_shared_component_is_asked_for_expose_though_no_uses_lists_it() {
    let components = [
        component(".", "component ."),
        component("a", "component a"),
        component("e", "component e\nshared"),
    ];
    let rules = CoverageHelpers::components(&components);
    assert_eq!(
        rule(&rules, "expose").totals.keys().collect::<Vec<_>>(),
        ["e"]
    );
}

#[test]
fn require_boundary_fails_a_component_without_never() {
    let components = [
        component(".", "component .\nrequire boundary"),
        component("a", "component a"),
        component("b", "component b\nnever a"),
    ];
    let mut rules = CoverageHelpers::components(&components);
    let found = CoverageHelpers::findings(&mut rules, &empty());
    assert_eq!(found.len(), 1, "{found:?}");
    let d = &found[0];
    assert_eq!(d.code, Code::C0034);
    assert_eq!(d.stage, Stage::Intent);
    assert_eq!(d.file, "a/.connor.md");
    assert_eq!(
        (d.component.as_deref(), d.target.as_deref()),
        (Some("a"), Some("boundary"))
    );
    assert_eq!(
        d.message,
        "component `a` has no `never` line (a folder, a package or an effect); the root spec says `require boundary`"
    );
    assert!(Code::C0034.explain().contains("allow C0034 boundary"));
}

#[test]
fn the_baseline_keeps_known_gaps_out_of_the_findings() {
    let components = [
        component(".", "component .\nrequire boundary\nrequire holds"),
        component("a", "component a"),
        component("b", "component b"),
    ];
    let baseline = Baseline {
        version: 1,
        findings: [
            ("C0034|a|boundary".to_string(), 1),
            ("C0034|a|holds".to_string(), 1),
            ("C0034|b|holds".to_string(), 1),
        ]
        .into_iter()
        .collect(),
    };
    let mut rules = CoverageHelpers::components(&components);
    let found = CoverageHelpers::findings(&mut rules, &baseline);
    let keys: Vec<String> = found.iter().map(Diagnostic::key).collect();
    assert_eq!(keys, ["C0034|b|boundary"], "only the new gap fails");
    assert!(rule(&rules, "holds").gaps.iter().all(|g| g.baselined));
    let coverage = Coverage { rules };
    let snapshot = CoverageHelpers::snapshot(&coverage);
    assert_eq!(snapshot.findings.len(), 4, "{snapshot:?}");
}

#[test]
fn layer_is_inherited_and_the_root_is_exempt() {
    let components = [
        component(".", "component .\nlayers app > infra\nrequire layer"),
        component("a", "component a\nlayer app"),
        component("a/x", "component a/x"),
        component("b", "component b"),
    ];
    let mut rules = CoverageHelpers::components(&components);
    let layer = rule(&rules, "layer");
    assert_eq!((layer.covered, layer.total), (2, 3));
    // Each counted component owns one item of the rule; the root owns none.
    let owners: Vec<&str> = layer.totals.keys().map(String::as_str).collect();
    assert_eq!(owners, ["a", "a/x", "b"]);
    assert_eq!(layer.totals.values().sum::<usize>(), layer.total);
    let found = CoverageHelpers::findings(&mut rules, &empty());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].component.as_deref(), Some("b"));
}

#[test]
fn the_coverage_line_names_every_rule() {
    let components = [
        component(".", "component .\nrequire effects"),
        component("a", "component a\neffects none"),
    ];
    let coverage = Coverage {
        rules: CoverageHelpers::components(&components),
    };
    assert_eq!(
        coverage.line(),
        "coverage: boundary 0/1 · layer 0/1 · expose 0/0 · effects 1/1 (required) · holds 0/1"
    );
}

/// A crate whose `Routes` serve two HTTP routes; `a`'s flow names only one handler, and
/// `b` names the other through a folder it lists under `never`.
fn routes_repo(name: &str) -> crate::scope::TestRepo {
    let dir = crate::scope::TestRepo::new(name);
    let files = [
        (".connor.jsonc", "{ \"title\": \"R\", \"oneLiner\": \"O\" }"),
        (
            ".connor.md",
            "```connor\ncomponent .\nrequire flows for entries\n```\n",
        ),
        (
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\"]\nresolver = \"2\"\n",
        ),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        ),
        (
            "a/.connor.jsonc",
            "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
        ),
        (
            "a/.connor.md",
            "```connor\ncomponent a\nentry a.Routes::build\nflow health\n  a.Routes::health -> a.Routes::inner\n```\n",
        ),
        (
            "a/src/lib.rs",
            "pub struct Router;\n\nimpl Router {\n    pub fn route(self, _path: &str, _method: Method) -> Self {\n        self\n    }\n}\n\npub struct Method;\n\npub fn get(_handler: fn()) -> Method {\n    Method\n}\n\npub struct Routes;\n\nimpl Routes {\n    pub fn build() -> Router {\n        Router\n            .route(\"/health\", get(Self::health))\n            .route(\"/other\", get(Self::other))\n    }\n\n    pub fn health() {\n        Self::inner();\n    }\n\n    pub fn other() {}\n\n    fn inner() {}\n}\n",
        ),
        (
            "b/.connor.jsonc",
            "{ \"title\": \"B\", \"oneLiner\": \"O\" }",
        ),
        (
            "b/.connor.md",
            "```connor\ncomponent b\nnever a\nflow other\n  a.Routes::other -> a.Routes::inner\n```\n",
        ),
    ];
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    dir
}

#[test]
fn routes_and_entries_need_a_flow() {
    let ra = std::process::Command::new("rust-analyzer")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ra {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = routes_repo("coverage-entries");
    let scip = crate::scip::ScipIndex::new();
    let run = || {
        super::super::CheckHelpers::run(&dir, &scip, super::super::CheckMode::AllStages).unwrap()
    };
    let report = run();
    let found: Vec<(Code, &str, Option<usize>, &str)> = report
        .diagnostics
        .iter()
        .map(|d| (d.code, d.file.as_str(), d.line, d.message.as_str()))
        .collect();
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found.contains(&(
            Code::C0033,
            "a/.connor.md",
            Some(3),
            "entry point `entry a.Routes::build` is in no flow"
        )),
        "{found:?}"
    );
    assert!(
        found.contains(&(
            Code::C0033,
            "a/src/lib.rs",
            Some(21),
            "entry point `GET /other -> other` is in no flow"
        )),
        "{found:?}"
    );
    let never = found.iter().find(|f| f.0 == Code::C0012).unwrap();
    assert!(
        never.3.contains("`a` is under `never a` of `b`"),
        "a flow through a `never` folder covers nothing: {found:?}"
    );
    let entries = &report.coverage.rules[0];
    assert_eq!(
        (entries.rule.as_str(), entries.covered, entries.total),
        ("flows for entries", 1, 3)
    );
    assert_eq!(report.coverage, run().coverage, "same input, same coverage");

    std::fs::write(
        dir.join(COVERAGE_FILE),
        "{ \"version\": 1, \"findings\": { \"C0033|a|Routes::other\": 1 } }\n",
    )
    .unwrap();
    let report = run();
    let codes: Vec<String> = report.diagnostics.iter().map(Diagnostic::key).collect();
    assert_eq!(
        codes,
        ["C0033|a|Routes::build", "C0012|b|other"],
        "the baselined route is no finding"
    );
    assert!(report.coverage.rules[0].gaps.iter().any(|g| g.baselined));
}
