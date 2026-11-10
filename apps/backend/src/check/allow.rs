use std::collections::BTreeMap;

use super::components::Component;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scope::{AllowEntry, ScopeHelpers};
use crate::spec::{Requirement, SpecDate};

/// A valid `allow` entry, resolved to the component that holds it.
struct ActiveAllow<'a> {
    component: &'a str,
    code: Code,
    target: String,
    entry: AllowEntry,
    /// Where the allow is written (`.connor.jsonc` or `.connor.md`) and its line.
    file: String,
    line: Option<usize>,
    used: bool,
}

/// What a valid, unexpired `allow` says besides its code and target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AllowNote {
    pub reason: String,
    pub until: Option<String>,
    pub issue: Option<String>,
}

/// A valid `allow` that ends within a few days (`connor check -v`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiringAllow {
    pub component: String,
    pub code: Code,
    pub target: String,
    pub until: String,
    /// Where the allow is written and its line.
    pub file: String,
    pub line: Option<usize>,
}

pub(super) struct AllowHelpers;

impl AllowHelpers {
    /// Suppresses findings covered by a valid `allow`. Adds C0006 for invalid allows,
    /// C0025 for allows past their `until` (`today` is a `YYYY-MM-DD` date; an expired
    /// allow suppresses nothing) and C0007 for valid allows that match no finding.
    /// Matching runs on the raw findings, before anything is suppressed.
    pub(super) fn apply(
        components: &[Component],
        raw: Vec<Diagnostic>,
        today: &str,
    ) -> Vec<Diagnostic> {
        let (mut active, mut out) = Self::collect(components, today);
        for diagnostic in raw {
            let mut suppressed = false;
            for allow in &mut active {
                if Self::matches(allow, &diagnostic) {
                    allow.used = true;
                    suppressed = true;
                }
            }
            if !suppressed {
                out.push(diagnostic);
            }
        }
        out.extend(active.iter().filter(|a| !a.used).map(Self::unused));
        out
    }

    /// `(component, code, target) -> note` of every valid, unexpired allow.
    pub(super) fn reasons(
        components: &[Component],
        today: &str,
    ) -> BTreeMap<(String, Code, String), AllowNote> {
        let (active, _) = Self::collect(components, today);
        active
            .into_iter()
            .map(|a| {
                let AllowEntry {
                    reason,
                    until,
                    issue,
                    ..
                } = a.entry;
                let note = AllowNote {
                    reason: reason.unwrap_or_default(),
                    until,
                    issue,
                };
                ((a.component.to_string(), a.code, a.target), note)
            })
            .collect()
    }

    /// Valid, unexpired allows whose `until` is at most `days` days after `today`.
    pub(super) fn expiring(components: &[Component], today: &str, days: i64) -> Vec<ExpiringAllow> {
        let Some(last) = SpecDate::days(today).map(|d| SpecDate::from_days(d + days)) else {
            return Vec::new();
        };
        let (active, _) = Self::collect(components, today);
        active
            .into_iter()
            .filter_map(|a| {
                let until = a.entry.until.filter(|u| *u <= last)?;
                Some(ExpiringAllow {
                    component: a.component.to_string(),
                    code: a.code,
                    target: a.target,
                    until,
                    file: a.file,
                    line: a.line,
                })
            })
            .collect()
    }

    /// Valid, unexpired allows, plus C0006 for every invalid one and C0025 for every
    /// expired one.
    fn collect<'a>(
        components: &'a [Component],
        today: &str,
    ) -> (Vec<ActiveAllow<'a>>, Vec<Diagnostic>) {
        let require_until = components
            .iter()
            .find(|c| c.folder == ".")
            .and_then(|c| c.spec.as_ref())
            .is_some_and(|spec| {
                spec.requires
                    .iter()
                    .any(|r| r.rule == Requirement::AllowUntil)
            });
        let mut active = Vec::new();
        let mut invalid = Vec::new();
        for component in components {
            let Some(intent) = component.intent() else {
                continue;
            };
            for (entry, line) in intent.allows {
                match Self::validate(&entry, require_until) {
                    Ok(_) if entry.until.as_deref().is_some_and(|u| u < today) => {
                        invalid.push(Self::expired(&entry, &intent.file, line, component));
                    }
                    Ok(code) => active.push(ActiveAllow {
                        component: &component.folder,
                        code,
                        target: ScopeHelpers::normalize_rel_folder(&entry.target),
                        entry,
                        file: intent.file.clone(),
                        line,
                        used: false,
                    }),
                    Err(problem) => invalid.push(Diagnostic {
                        file: intent.file.clone(),
                        line,
                        code: Code::C0006,
                        message: format!(
                            "`allow` for `{}` `{}` {problem}",
                            entry.code, entry.target
                        ),
                        help: Some(
                            "fix the entry, e.g. `allow C0004 <folder> reason \"<why>\"`"
                                .to_string(),
                        ),
                        component: Some(component.folder.clone()),
                        target: None,
                        stage: Stage::Intent,
                    }),
                }
            }
        }
        (active, invalid)
    }

    fn expired(
        entry: &AllowEntry,
        file: &str,
        line: Option<usize>,
        component: &Component,
    ) -> Diagnostic {
        let issue = entry
            .issue
            .as_deref()
            .map_or(String::new(), |i| format!(" (issue {i})"));
        Diagnostic {
            file: file.to_string(),
            line,
            code: Code::C0025,
            message: format!(
                "`allow` for `{}` `{}` expired on {}{issue}; its finding is reported again",
                entry.code,
                entry.target,
                entry.until.as_deref().unwrap_or_default()
            ),
            help: Some(
                "fix the finding and delete the `allow`, or set a later `until`".to_string(),
            ),
            component: Some(component.folder.clone()),
            target: None,
            stage: Stage::Intent,
        }
    }

    fn validate(entry: &AllowEntry, require_until: bool) -> Result<Code, String> {
        let code =
            Code::parse(&entry.code).ok_or_else(|| format!("has unknown code `{}`", entry.code))?;
        if !code.allowable() {
            return Err(format!("cannot suppress `{code}`; fix the finding instead"));
        }
        if entry.target.trim().is_empty() {
            return Err("has no `target`".to_string());
        }
        if entry.reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
            return Err("has no `reason`".to_string());
        }
        match entry.until.as_deref() {
            Some(until) if SpecDate::parse(until).is_none() => {
                return Err(format!("has `until` `{until}`, not a date `YYYY-MM-DD`"));
            }
            None if require_until => {
                return Err("has no `until`; the root spec says `require allow until`".to_string());
            }
            _ => {}
        }
        Ok(code)
    }

    fn matches(allow: &ActiveAllow<'_>, diagnostic: &Diagnostic) -> bool {
        allow.code == diagnostic.code
            && diagnostic.component.as_deref() == Some(allow.component)
            && diagnostic.target.as_deref() == Some(allow.target.as_str())
    }

    fn unused(allow: &ActiveAllow<'_>) -> Diagnostic {
        Diagnostic {
            file: allow.file.clone(),
            line: allow.line,
            code: Code::C0007,
            message: format!(
                "`allow` for `{}` `{}` matches no finding",
                allow.entry.code, allow.entry.target
            ),
            help: Some("delete this `allow`".to_string()),
            component: Some(allow.component.to_string()),
            target: None,
            // Known unused only once the stage of the allowed code has run.
            stage: allow.code.stage().max(Stage::Intent),
        }
    }
}

#[cfg(test)]
mod tests {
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
                "`allow` for `C0004` `b` has `until` `2027-02-30`, not a date `YYYY-MM-DD`"
                    .to_string()
            )]
        );
    }
}
