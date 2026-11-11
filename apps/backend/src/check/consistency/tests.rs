use std::path::Path;
use std::time::Instant;

use super::*;
use crate::spec::SpecParser;

fn component(folder: &str, body: &str) -> Component {
    let spec = SpecParser::parse_dsl(&format!("component {folder}\n{body}\n"), folder).unwrap();
    Component {
        folder: folder.to_string(),
        meta: None,
        spec: Some(spec),
    }
}

fn found(components: &[Component]) -> Vec<(Code, String, Option<usize>, String)> {
    ConsistencyHelpers::check(components)
        .into_iter()
        .map(|d| (d.code, d.file, d.line, d.message))
        .collect()
}

fn layered(a: &str, b: &str) -> Vec<Component> {
    vec![
        component(".", "layers app > domain"),
        component("a", &format!("layer domain\n{a}")),
        component("b", &format!("layer app\n{b}")),
    ]
}

#[test]
fn a_clean_spec_has_no_finding() {
    let components = vec![
        component(".", "layers app > domain\ntag ui never tag db"),
        component("a", "layer app\ntag ui\nuses b\nflow f\n  a.run -> b.go"),
        component("b", "layer domain\nuses c\nnever d"),
        component("d", "layer domain"),
        component("c", "layer domain\ntag db"),
    ];
    assert_eq!(found(&components), []);
}

#[test]
fn uses_up_the_layers_is_a_contradiction_with_its_minimal_core() {
    let out = found(&layered("uses b", ""));
    assert_eq!(out.len(), 1, "{out:?}");
    let (code, file, line, message) = &out[0];
    assert_eq!(
        (*code, file.as_str(), *line),
        (Code::C0037, "a/.connor.md", Some(3))
    );
    assert_eq!(
        message,
        "contradictory spec: these lines cannot all hold: `.connor.md:2` `layers app > domain`; \
         `a/.connor.md:2` `layer domain`; `a/.connor.md:3` `uses b`; `b/.connor.md:2` `layer app`"
    );
}

#[test]
fn a_chain_of_uses_into_a_never_folder_is_a_contradiction() {
    let components = vec![
        component("a", "uses b\nnever c\nnever d"),
        component("b", "uses c"),
        component("c", ""),
        component("d", ""),
    ];
    let out = found(&components);
    assert_eq!(out.len(), 1, "{out:?}");
    // `never d` holds, so the core leaves it out.
    assert!(
        out[0].3.ends_with(
            "`a/.connor.md:2` `uses b`; `a/.connor.md:3` `never c`; `b/.connor.md:2` `uses c`"
        ),
        "{out:?}"
    );
}

#[test]
fn a_flow_step_against_never_direct_and_a_tag_rule() {
    let components = vec![
        component(".", "tag ui never tag db"),
        component("a", "tag ui\nnever direct b\nflow f\n  a.run -> b.go"),
        component("b", "tag db"),
    ];
    let out: Vec<_> = found(&components)
        .into_iter()
        .filter(|d| d.0 == Code::C0037)
        .collect();
    // The step needs an undeclared dependency (one core), and the core's lines leave the
    // formula, so the tag rule against the same step is not reported again.
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].3.contains("flow `f`: `a.run -> b.go`"), "{out:?}");
}

#[test]
fn a_reach_step_with_no_chain_of_uses_is_a_contradiction() {
    let ok = vec![
        component("a", "uses b\nflow f\n  a.run ~> c.go within 2"),
        component("b", "uses c"),
        component("c", ""),
    ];
    assert_eq!(found(&ok), []);
    let too_far = vec![
        component("a", "uses b\nflow f\n  a.run ~> d.go within 2"),
        component("b", "uses c"),
        component("c", "uses d"),
        component("d", ""),
    ];
    let out = found(&too_far);
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(out[0].2, Some(4));
}

#[test]
fn a_step_into_a_shared_component_needs_no_uses_entry() {
    let unlisted = |shared: &str| {
        vec![
            component("a", "flow f\n  a.run -> b.go\n  a.run ~> c.go within 2"),
            component("b", shared),
            component("c", "shared"),
        ]
    };
    assert_eq!(found(&unlisted("shared")), []);
    // Without `shared`, the `->` step needs `uses b`.
    let out = found(&unlisted(""));
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].3.contains("has no `uses b`"), "{out:?}");
    // `never` still forbids a shared component.
    let never = vec![
        component("a", "never b\nflow f\n  a.run -> b.go"),
        component("b", "shared"),
    ];
    assert_eq!(found(&never).len(), 1);
}

#[test]
fn a_step_with_a_generated_end_adds_nothing() {
    let components = vec![
        component("a", "never b\nflow f\n  a.run -> b.Greeter"),
        component("b", "generated Greeter by \"tonic-build\""),
    ];
    assert_eq!(found(&components), []);
}

#[test]
fn a_used_crate_in_a_forbidden_effect_is_a_contradiction() {
    let components = vec![
        component(".", "effect net = crate:reqwest"),
        component("a", "uses crate:reqwest\nnever transitive effect net"),
        component("b", "uses crate:reqwest\neffects none"),
        component("c", "uses crate:reqwest\neffects net"),
    ];
    let out = found(&components);
    let files: Vec<&str> = out.iter().map(|d| d.1.as_str()).collect();
    assert_eq!(files, ["a/.connor.md", "b/.connor.md"], "{out:?}");
}

#[test]
fn an_allow_takes_its_line_out_of_the_formula() {
    let out = found(&layered("uses b\nallow C0024 b reason \"moving\"", ""));
    assert_eq!(out, []);
}

#[test]
fn a_never_the_layers_imply_is_a_redundancy_warning() {
    let out = found(&layered("never b\nnever direct b", ""));
    assert_eq!(
        out.iter().map(|d| (d.0, d.2)).collect::<Vec<_>>(),
        [(Code::C0039, Some(3)), (Code::C0039, Some(4))]
    );
    assert!(Code::C0039.is_warning());
    assert!(
        out[0]
            .3
            .contains("`b` (layer `app`) is above `a` (layer `domain`)"),
        "{out:?}"
    );
}

#[test]
fn a_never_with_an_unlayered_way_round_is_not_redundant() {
    // `c` has no layer: `a -> c -> b` is a chain the layers allow.
    let mut components = layered("never b\nnever direct b", "");
    components.push(component("c", ""));
    let out = found(&components);
    assert_eq!(
        out.iter().map(|d| (d.0, d.2)).collect::<Vec<_>>(),
        [(Code::C0039, Some(4))]
    );
    // A `never` down the layers is not implied.
    assert_eq!(found(&layered("", "never a")), []);
}

#[test]
fn a_tag_rule_implies_never_direct() {
    let components = vec![
        component(".", "tag ui never tag db"),
        component("a", "tag ui\nnever direct b"),
        component("b", "tag db"),
    ];
    let out = found(&components);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(out[0].3.contains("`tag ui never tag db`"), "{out:?}");
}

/// The repo's own specs are consistent, and the check stays fast.
#[test]
fn this_repo_is_consistent_and_fast() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let folders = ComponentHelpers::scan(&root).unwrap();
    let components = ComponentHelpers::load(&root, &folders).unwrap().components;
    let started = Instant::now();
    let out = ConsistencyHelpers::check(&components);
    let took = started.elapsed();
    let errors: Vec<&Diagnostic> = out.iter().filter(|d| !d.code.is_warning()).collect();
    assert_eq!(errors, Vec::<&Diagnostic>::new());
    assert!(took.as_secs() < 5, "took {took:?}");
}

#[test]
fn a_direct_call_step_around_a_guard_gate_is_a_contradiction() {
    let guard = "guard a.Hooks -> b.spawn via a.Hooks::checked";
    let bypass = vec![
        component(
            "a",
            &format!("uses b\n{guard}\nflow f\n  a.Hooks::run -> b.spawn"),
        ),
        component("b", ""),
    ];
    let out = found(&bypass);
    assert_eq!(out.len(), 1, "{out:?}");
    assert!(
        out[0]
            .3
            .contains("`guard a.Hooks -> b.spawn via a.Hooks::checked`"),
        "{out:?}"
    );
    // A step from the gate itself passes it.
    let through = vec![
        component(
            "a",
            &format!("uses b\n{guard}\nflow f\n  a.Hooks::checked -> b.spawn"),
        ),
        component("b", ""),
    ];
    assert_eq!(found(&through), []);
}
