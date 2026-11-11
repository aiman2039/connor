//! Flow steps against a real index: each step needs the call (or reference) it names.

use crate::check::Code;
use crate::check::tests::{
    FLOW_BASE, codes, flow_codes, flow_workspace, md, run, rust_analyzer_available, workspace,
};

#[test]
fn real_index_checks_flow_steps() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = workspace("");
    std::fs::write(
        dir.join("a/.connor.jsonc"),
        "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
    )
    .unwrap();
    std::fs::write(
        dir.join("a/.connor.md"),
        md("component a\nuses b\nflow greet\n  a.run -> b.hello\n  b.hello -> a.run\n  branch a.run -> b.missing\n  branch a.run -> nope\n"),
    )
    .unwrap();
    let report = run(&dir);
    assert_eq!(
        codes(&report),
        [
            (Code::C0011, "a/.connor.md", Some(8)),
            // `b` does not list `a` in `uses`: the spec contradicts itself (stage 2).
            (Code::C0037, "a/.connor.md", Some(8)),
            (Code::C0012, "a/.connor.md", Some(9)),
            (Code::C0012, "a/.connor.md", Some(10)),
        ],
        "{:?}",
        report.diagnostics
    );
    assert_eq!(
        report.diagnostics[0].message,
        "flow `greet` step `b.hello -> a.run` has no code behind it"
    );
    assert!(
        report.diagnostics[2]
            .message
            .ends_with("unknown symbol `missing` in `b`")
    );
    assert!(
        report.diagnostics[3]
            .message
            .ends_with("`nope` is not a component")
    );
}

#[test]
fn real_index_unconnected_steps_are_c0018() {
    let lib = format!("{FLOW_BASE}pub fn two() -> u8 {{\n    b::other()\n}}\n");
    let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  a.two -> b.other\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::C0018);
    assert_eq!(found[0].1, Some(8));
    assert!(found[0].2.contains("does not continue from `b.hello`"));
}

#[test]
fn real_index_a_type_mention_is_not_a_call() {
    let lib = format!("{FLOW_BASE}pub fn mentions() -> Option<b::Config> {{\n    None\n}}\n");
    let found = flow_codes(&lib, "flow f\n  a.mentions -> b.Config\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::C0018);
    assert!(found[0].2.contains("not a function"), "{found:?}");
    // The `=>` arrow states what the code does.
    assert_eq!(flow_codes(&lib, "flow f\n  a.mentions => b.Config\n"), []);
}

#[test]
fn real_index_bare_ambiguous_and_unqualified_names_are_c0012() {
    let lib = format!(
        "{FLOW_BASE}pub mod x {{\n    pub fn helper() -> u8 {{\n        b::hello()\n    }}\n}}\npub mod y {{\n    pub fn helper() -> u8 {{\n        0\n    }}\n}}\npub struct Run;\nimpl Run {{\n    pub fn go(&self) -> u8 {{\n        b::hello()\n    }}\n}}\n"
    );
    // Two `helper`s: only `x::helper` calls `b`, and the old bare match would pass.
    let found = flow_codes(&lib, "flow f\n  a.helper -> b.hello\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::C0012);
    assert!(
        found[0].2.contains("ambiguous symbol `helper`"),
        "{found:?}"
    );
    assert_eq!(flow_codes(&lib, "flow f\n  a.x::helper -> b.hello\n"), []);
    let found = flow_codes(&lib, "flow f\n  a.y::helper -> b.hello\n");
    assert_eq!(found[0].0, Code::C0011);
    // A method needs its type.
    let found = flow_codes(&lib, "flow f\n  a.go -> b.hello\n");
    assert_eq!(found[0].0, Code::C0012);
    assert!(found[0].2.contains("write `Run::go`"), "{found:?}");
    assert_eq!(flow_codes(&lib, "flow f\n  a.Run::go -> b.hello\n"), []);
}

#[test]
fn real_index_a_cargo_line_does_not_close_a_step() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    // `a` has the Cargo dependency on `b` and no reference to it.
    let dir = flow_workspace("pub fn run() {}\n", "flow f\n  a -> b\n");
    std::fs::write(
        dir.join("a/.connor.md"),
        md("component a\nuses b\nallow C0005 b reason \"Cargo only here\"\nflow f\n  a -> b\n"),
    )
    .unwrap();
    let report = run(&dir);
    let c0011: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.code == Code::C0011)
        .collect();
    assert_eq!(c0011.len(), 1, "{:?}", report.diagnostics);
}

#[test]
fn real_index_test_code_does_not_count() {
    let lib = format!(
        "{FLOW_BASE}#[cfg(test)]\nmod tests {{\n    #[test]\n    fn only_in_a_test() {{\n        b::other();\n    }}\n}}\n"
    );
    // A real call from a test function: the symbol is test code.
    let found = flow_codes(&lib, "flow f\n  a.only_in_a_test -> b.other\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::C0012, "{found:?}");
    assert!(
        found[0].2.contains("only defined in test code"),
        "{found:?}"
    );
    // A component-level step whose only call is in a test is open.
    let found = flow_codes(&lib, "flow f\n  a -> b.other\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::C0011, "{found:?}");
}

#[test]
fn real_index_a_trait_call_binds_to_the_trait_method() {
    let lib = format!("{FLOW_BASE}pub fn dispatch(g: &dyn b::Greet) {{\n    g.greet();\n}}\n");
    assert_eq!(
        flow_codes(&lib, "flow f\n  a.dispatch -> b.Greet::greet\n"),
        []
    );
    // The implementation is not called directly: it is an open step, not a pass.
    let found = flow_codes(&lib, "flow f\n  a.dispatch -> b.Real::greet\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, Code::C0011, "{found:?}");
}

#[test]
fn real_index_emits_binds_to_a_real_symbol() {
    let lib = format!(
        "{FLOW_BASE}pub fn build() -> b::Config {{\n    b::Config\n}}\npub fn use_it() -> u8 {{\n    build();\n    b::LIMIT\n}}\n"
    );
    // Bare word and unknown symbol.
    let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  emits report\n");
    assert_eq!(found[0].0, Code::C0012, "{found:?}");
    let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  emits b.Nope\n");
    assert_eq!(found[0].0, Code::C0012, "{found:?}");
    // A real symbol that no function of the flow refers to.
    let found = flow_codes(&lib, "flow f\n  a.run -> b.hello\n  emits b.Config\n");
    assert_eq!(found[0].0, Code::C0011, "{found:?}");
    assert!(found[0].2.contains("no function of the flow"), "{found:?}");
    // Connected flow with a branch, a `=>` step and a bound `emits`.
    let found = flow_codes(
        &lib,
        "flow f\n  a.use_it -> a.build\n  a.build => b.Config\n  branch a.use_it => b.LIMIT\n  emits b.Config\n",
    );
    assert_eq!(found, []);
}

#[test]
fn real_index_open_flow_step_can_be_allowed() {
    if !rust_analyzer_available() {
        crate::scope::test_skip::skipped("rust-analyzer not installed");
        return;
    }
    let dir = workspace("");
    std::fs::write(
        dir.join("a/.connor.jsonc"),
        "{ \"title\": \"A\", \"oneLiner\": \"O\" }",
    )
    .unwrap();
    std::fs::write(
        dir.join("a/.connor.md"),
        md("component a\nuses b\nallow C0011 planned reason \"not built yet\"\nflow planned\n  a.run -> b.hello\n  b.hello -> a.run\n"),
    )
    .unwrap();
    // The allow's target is the flow name; it lives in the component that owns the spec.
    let report = run(&dir);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}
