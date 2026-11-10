//! Tests of the `allow` entries (C0006, C0007, C0025) (a `_test` file: not counted as owned code by C0014).

use super::*;
use crate::scope::ConnorFolderMeta;

fn component(folder: &str, allow: &[(&str, &str, Option<&str>)]) -> Component {
    Component {
        folder: folder.to_string(),
        meta: Some(ConnorFolderMeta {
            allow: allow
                .iter()
                .map(|(code, target, reason)| AllowEntry {
                    code: (*code).to_string(),
                    target: (*target).to_string(),
                    reason: reason.map(ToString::to_string),
                    until: None,
                    issue: None,
                })
                .collect(),
            ..ConnorFolderMeta::default()
        }),
        spec: None,
    }
}

const TODAY: &str = "2027-01-31";

/// A component whose `.connor.md` holds `dsl` after `component <folder>`.
fn spec_component(folder: &str, dsl: &str) -> Component {
    let text = format!("component {folder}\n{dsl}\n");
    Component {
        folder: folder.to_string(),
        meta: Some(ConnorFolderMeta::default()),
        spec: Some(crate::spec::SpecParser::parse_dsl(&text, folder).unwrap()),
    }
}

fn finding(code: Code, component: &str, target: &str) -> Diagnostic {
    Diagnostic {
        file: format!("{component}/src/lib.rs"),
        line: Some(1),
        code,
        message: "m".to_string(),
        help: None,
        component: Some(component.to_string()),
        target: Some(target.to_string()),
        stage: code.stage(),
    }
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<(Code, String)> {
    diagnostics
        .iter()
        .map(|d| (d.code, d.message.clone()))
        .collect()
}

#[test]
fn matching_allow_suppresses() {
    let components = [component("a", &[("C0004", "b/", Some("migration"))])];
    let out = AllowHelpers::apply(&components, vec![finding(Code::C0004, "a", "b")], TODAY);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn allow_only_matches_its_own_component_and_code() {
    let components = [
        component("a", &[("C0004", "b", Some("r"))]),
        component("c", &[]),
    ];
    let raw = vec![
        finding(Code::C0004, "c", "b"),
        finding(Code::C0005, "a", "b"),
    ];
    let out = AllowHelpers::apply(&components, raw.clone(), TODAY);
    let mut expected = raw;
    expected.push(Diagnostic {
        file: "a/.connor.jsonc".to_string(),
        line: None,
        code: Code::C0007,
        message: "`allow` for `C0004` `b` matches no finding".to_string(),
        help: Some("delete this `allow`".to_string()),
        component: Some("a".to_string()),
        target: None,
        stage: Stage::Dependencies,
    });
    assert_eq!(out, expected);
}

#[test]
fn invalid_allows_are_c0006_and_suppress_nothing() {
    let components = [component(
        "a",
        &[
            ("C0004", "b", None),
            ("C0004", "b", Some("  ")),
            ("C0002", "b", Some("r")),
            ("C9999", "b", Some("r")),
            ("C0004", " ", Some("r")),
        ],
    )];
    let out = AllowHelpers::apply(&components, vec![finding(Code::C0004, "a", "b")], TODAY);
    assert_eq!(
        codes(&out),
        [
            (
                Code::C0006,
                "`allow` for `C0004` `b` has no `reason`".to_string()
            ),
            (
                Code::C0006,
                "`allow` for `C0004` `b` has no `reason`".to_string()
            ),
            (
                Code::C0006,
                "`allow` for `C0002` `b` cannot suppress `C0002`; fix the finding instead"
                    .to_string()
            ),
            (
                Code::C0006,
                "`allow` for `C9999` `b` has unknown code `C9999`".to_string()
            ),
            (
                Code::C0006,
                "`allow` for `C0004` ` ` has no `target`".to_string()
            ),
            (Code::C0004, "m".to_string()),
        ]
    );
}

#[test]
fn root_component_allows_c0001() {
    let components = [component(".", &[("C0001", "vendor/x", Some("vendored"))])];
    let out = AllowHelpers::apply(
        &components,
        vec![finding(Code::C0001, ".", "vendor/x")],
        TODAY,
    );
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn an_allow_covers_through_its_until_day_and_then_expires() {
    let components = [spec_component(
        "a",
        "allow C0004 b reason \"migration\" until 2027-01-31 issue #12",
    )];
    let raw = || vec![finding(Code::C0004, "a", "b")];
    assert!(AllowHelpers::apply(&components, raw(), "2027-01-31").is_empty());
    let out = AllowHelpers::apply(&components, raw(), "2027-02-01");
    assert_eq!(
        codes(&out),
        [
            (
                Code::C0025,
                "`allow` for `C0004` `b` expired on 2027-01-31 (issue #12); its finding is reported again"
                    .to_string()
            ),
            (Code::C0004, "m".to_string()),
        ]
    );
    assert_eq!(out[0].line, Some(2));
    // An expired allow is not also reported as unused.
    let out = AllowHelpers::apply(&components, Vec::new(), "2027-02-01");
    assert_eq!(
        out.iter().map(|d| d.code).collect::<Vec<_>>(),
        [Code::C0025]
    );
    assert!(AllowHelpers::reasons(&components, "2027-02-01").is_empty());
    let notes = AllowHelpers::reasons(&components, TODAY);
    let note = &notes[&("a".to_string(), Code::C0004, "b".to_string())];
    assert_eq!(note.until.as_deref(), Some("2027-01-31"));
    assert_eq!(note.issue.as_deref(), Some("#12"));
}

#[test]
fn require_allow_until_makes_a_bare_allow_c0006() {
    let root = spec_component(".", "require allow until");
    let a = spec_component("a", "allow C0004 b reason \"r\"");
    let raw = || vec![finding(Code::C0004, "a", "b")];
    let out = AllowHelpers::apply(&[root, a.clone()], raw(), TODAY);
    assert_eq!(
        codes(&out),
        [
            (
                Code::C0006,
                "`allow` for `C0004` `b` has no `until`; the root spec says `require allow until`"
                    .to_string()
            ),
            (Code::C0004, "m".to_string()),
        ]
    );
    let out = AllowHelpers::apply(&[a], raw(), TODAY);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn expiring_lists_allows_that_end_within_the_window() {
    let components = [spec_component(
        "a",
        "allow C0004 b reason \"r\" until 2027-02-10\nallow C0004 c reason \"r\" until 2027-06-01\nallow C0004 d reason \"r\"",
    )];
    let soon = AllowHelpers::expiring(&components, TODAY, 30);
    let found: Vec<(&str, &str)> = soon
        .iter()
        .map(|e| (e.target.as_str(), e.until.as_str()))
        .collect();
    assert_eq!(found, [("b", "2027-02-10")]);
    assert!(AllowHelpers::expiring(&components, "2027-02-11", 30).is_empty());
}

#[test]
fn a_bad_until_in_connor_jsonc_is_c0006() {
    let mut bad = component("a", &[("C0004", "b", Some("r"))]);
    if let Some(meta) = bad.meta.as_mut() {
        meta.allow[0].until = Some("2027-02-30".to_string());
    }
    let out = AllowHelpers::apply(&[bad], Vec::new(), TODAY);
    assert_eq!(
        codes(&out),
        [(
            Code::C0006,
            "`allow` for `C0004` `b` has `until` `2027-02-30`, not a date `YYYY-MM-DD`".to_string()
        )]
    );
}
