//! Tests of the dependency rules (a `_test` file: not counted as owned code by C0014).

use super::*;
use crate::scope::ConnorFolderMeta;

const FOLDERS: [&str; 4] = [".", "a", "a/inner", "b"];

fn scip_ref(from_file: &str, to_file: &str, name: &str, callable: bool) -> ScipRef {
    ScipRef {
        from_id: None,
        to_id: name.to_string(),
        from_file: from_file.to_string(),
        to_file: to_file.to_string(),
        line: 7,
        callee_name: name.to_string(),
        callee_signature: String::new(),
        callee_kind: if callable { "Function" } else { "Struct" }.to_string(),
        callee_callable: callable,
        from_test: false,
    }
}

fn component(folder: &str, deps: &[&str]) -> Component {
    Component {
        folder: folder.to_string(),
        meta: Some(ConnorFolderMeta {
            title: Some("T".to_string()),
            one_liner: Some("O".to_string()),
            declared_deps: deps.iter().map(ToString::to_string).collect(),
            ..ConnorFolderMeta::default()
        }),
        spec: None,
    }
}

fn edge(from: &str, to: &str) -> Edge {
    Edge {
        from: from.to_string(),
        to: to.to_string(),
        file: format!("{from}/src/lib.rs"),
        line: Some(1),
        via: "calls `f()`".to_string(),
        to_id: "f".to_string(),
        to_name: "f".to_string(),
        test: false,
    }
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<(Code, String)> {
    diagnostics
        .iter()
        .map(|d| (d.code, d.message.clone()))
        .collect()
}

#[test]
fn owner_is_deepest_component() {
    assert_eq!(
        DependencyHelpers::owner(&FOLDERS, "a/inner/x.rs"),
        Some("a/inner")
    );
    assert_eq!(DependencyHelpers::owner(&FOLDERS, "a/x.rs"), Some("a"));
    assert_eq!(DependencyHelpers::owner(&FOLDERS, "ab/x.rs"), Some("."));
    assert_eq!(DependencyHelpers::owner(&["a"], "c/x.rs"), None);
}

#[test]
fn scip_edges_skip_internal_and_parent_to_child() {
    let graph = ScipGraph {
        refs: vec![
            scip_ref("a/x.rs", "b/y.rs", "hello", true),
            scip_ref("a/x.rs", "a/z.rs", "same", true),
            scip_ref("a/x.rs", "a/inner/z.rs", "child", true),
            scip_ref("a/inner/z.rs", "a/x.rs", "parent", false),
            scip_ref("x.rs", "b/y.rs", "root_to_child", true),
        ],
        ..ScipGraph::default()
    };
    let edges = DependencyHelpers::scip_edges(&FOLDERS, &graph);
    let pairs: Vec<(&str, &str, &str)> = edges
        .iter()
        .map(|e| (e.from.as_str(), e.to.as_str(), e.via.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("a/inner", "a", "uses type `parent`"),
            ("a", "b", "calls `hello()`"),
        ]
    );
}

#[test]
fn scip_edges_count_constants_statics_and_enum_variants() {
    let with_kind = |to_file: &str, name: &str, kind: &str| ScipRef {
        callee_kind: kind.to_string(),
        ..scip_ref("a/x.rs", to_file, name, false)
    };
    let graph = ScipGraph {
        refs: vec![
            with_kind("b/y.rs", "META_FILE", "Constant"),
            with_kind("c/y.rs", "NEXT", "StaticVariable"),
            with_kind("y.rs", "C0004", "EnumMember"),
            with_kind("b/y.rs", "title", "Field"),
            with_kind("b/y.rs", "b", "Module"),
        ],
        ..ScipGraph::default()
    };
    let edges = DependencyHelpers::scip_edges(&[".", "a", "b", "c"], &graph);
    let pairs: Vec<(&str, &str)> = edges
        .iter()
        .map(|e| (e.to.as_str(), e.via.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("b", "uses constant `META_FILE`"),
            ("c", "uses static `NEXT`"),
            (".", "uses enum variant `C0004`"),
        ]
    );
}

#[test]
fn the_smallest_reference_is_the_evidence_of_a_pair() {
    let at = |file: &str, line: u32, name: &str| ScipRef {
        line,
        ..scip_ref(file, "b/y.rs", name, true)
    };
    let graph = ScipGraph {
        refs: vec![
            at("a/z.rs", 1, "late"),
            at("a/x.rs", 9, "second"),
            at("a/x.rs", 4, "first"),
        ],
        ..ScipGraph::default()
    };
    let edges = DependencyHelpers::first_per_pair(DependencyHelpers::scip_edges(&FOLDERS, &graph));
    assert_eq!(edges.len(), 1);
    assert_eq!((edges[0].file.as_str(), edges[0].line), ("a/x.rs", Some(4)));
    assert_eq!(edges[0].to_name, "first");
}

#[test]
fn first_evidence_per_pair_wins() {
    let mut later = edge("a", "b");
    later.file = "a/Cargo.toml".to_string();
    let edges = DependencyHelpers::first_per_pair(vec![edge("a", "b"), later]);
    assert_eq!(edges, [edge("a", "b")]);
}

#[test]
fn undeclared_dependency_is_c0004() {
    let components = [component("a", &[]), component("b", &[])];
    let diagnostics = DependencyHelpers::check(&components, &[edge("a", "b")]);
    assert_eq!(
        codes(&diagnostics),
        [(
            Code::C0004,
            "undeclared dependency: `a` uses `b` (calls `f()`)".to_string()
        )]
    );
    assert_eq!(diagnostics[0].file, "a/src/lib.rs");
    assert_eq!(
        diagnostics[0].help.as_deref(),
        Some("add `b` to `declaredDeps` in `a/.connor.jsonc`")
    );
}

#[test]
fn declared_dependency_is_clean() {
    let components = [component("a", &["b/"]), component("b", &[])];
    assert!(DependencyHelpers::check(&components, &[edge("a", "b")]).is_empty());
}

#[test]
fn unused_declared_dependency_is_c0005() {
    let components = [component("a", &["b"]), component("b", &[])];
    assert_eq!(
        codes(&DependencyHelpers::check(&components, &[])),
        [(
            Code::C0005,
            "declared dependency `b` is not used by `a`".to_string()
        )]
    );
}

#[test]
fn invalid_targets_are_c0003() {
    let components = [
        component("a", &["a", "missing", "a/inner"]),
        component("a/inner", &[]),
    ];
    let found: Vec<(Code, Stage)> = DependencyHelpers::targets(&components)
        .iter()
        .map(|d| (d.code, d.stage))
        .collect();
    assert_eq!(found, [(Code::C0003, Stage::Intent); 3]);
    // The dependency stage skips them: no C0005 for an invalid entry.
    assert!(DependencyHelpers::check(&components, &[]).is_empty());
}

#[test]
fn unparsed_component_is_skipped() {
    let components = [
        Component {
            folder: "a".to_string(),
            meta: None,
            spec: None,
        },
        component("b", &[]),
    ];
    assert!(DependencyHelpers::check(&components, &[edge("a", "b")]).is_empty());
}

#[test]
fn manifest_line_finds_dependency() {
    let text = "[package]\nname = \"a\"\n\n[dependencies]\nb-core = { path = \"../b\" }\nb = \"1\"\nalias = { package = \"zed\" }\n";
    assert_eq!(DependencyHelpers::manifest_line(text, "b"), Some(6));
    assert_eq!(DependencyHelpers::manifest_line(text, "b-core"), Some(5));
    assert_eq!(DependencyHelpers::manifest_line(text, "zed"), Some(7));
    assert_eq!(DependencyHelpers::manifest_line(text, "nope"), None);
}

fn spec_component(folder: &str, body: &str) -> Component {
    let text = format!("component {folder}\n{body}");
    Component {
        folder: folder.to_string(),
        meta: None,
        spec: Some(crate::spec::SpecParser::parse_dsl(&text, folder).expect("spec parses")),
    }
}

#[test]
fn a_spec_without_a_uses_line_still_needs_each_dependency() {
    let components = [spec_component("a", ""), spec_component("b", "")];
    let diagnostics = DependencyHelpers::check(&components, &[edge("a", "b")]);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, Code::C0004);
    assert_eq!(
        diagnostics[0].help.as_deref(),
        Some("add `b` to `uses` in `a/.connor.md`")
    );
}

#[test]
fn a_shared_component_needs_no_uses_entry_but_never_still_applies() {
    let components = [
        spec_component("a", ""),
        spec_component("b", "shared\n"),
        spec_component("c", "never b\n"),
    ];
    let edges = [edge("a", "b"), edge("c", "b")];
    let found: Vec<(Code, String)> = DependencyHelpers::check(&components, &edges)
        .iter()
        .map(|d| (d.code, d.component.clone().unwrap_or_default()))
        .collect();
    assert_eq!(found, [(Code::C0010, "c".to_string())]);
    // A listed shared component is still checked for use.
    let listed = [
        spec_component("a", "uses b\n"),
        spec_component("b", "shared\n"),
    ];
    assert_eq!(
        codes(&DependencyHelpers::check(&listed, &[])),
        [(
            Code::C0005,
            "declared dependency `b` is not used by `a`".to_string()
        )]
    );
}

#[test]
fn a_test_only_dependency_needs_no_uses_entry_but_makes_one_used() {
    let mut test_edge = edge("a", "b");
    test_edge.test = true;
    let bare = [spec_component("a", ""), spec_component("b", "")];
    assert!(DependencyHelpers::check(&bare, std::slice::from_ref(&test_edge)).is_empty());
    let listed = [spec_component("a", "uses b\n"), spec_component("b", "")];
    assert!(DependencyHelpers::check(&listed, &[test_edge]).is_empty());
}

#[test]
fn a_pair_is_test_only_when_all_its_evidence_is_test_code() {
    let mut in_test = edge("a", "b");
    in_test.test = true;
    let mut later = edge("a", "b");
    later.file = "a/src/z.rs".to_string();
    let edges = DependencyHelpers::first_per_pair(vec![in_test.clone(), later.clone()]);
    assert_eq!(edges, [later]);
    let edges = DependencyHelpers::first_per_pair(vec![in_test.clone()]);
    assert_eq!(edges, [in_test]);
}
