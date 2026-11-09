use std::collections::BTreeMap;

use super::components::Component;
use super::diagnostic::{Code, Diagnostic, Stage};
use crate::scope::{AllowEntry, ScopeHelpers};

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

pub(super) struct AllowHelpers;

impl AllowHelpers {
    /// Suppresses findings covered by a valid `allow`. Adds C0006 for invalid allows
    /// and C0007 for valid allows that match no finding. Matching runs on the raw
    /// findings, before anything is suppressed.
    pub(super) fn apply(components: &[Component], raw: Vec<Diagnostic>) -> Vec<Diagnostic> {
        let (mut active, mut out) = Self::collect(components);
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

    /// `(component, code, target) -> reason` of every valid allow.
    pub(super) fn reasons(components: &[Component]) -> BTreeMap<(String, Code, String), String> {
        let (active, _) = Self::collect(components);
        active
            .into_iter()
            .map(|a| {
                (
                    (a.component.to_string(), a.code, a.target),
                    a.entry.reason.unwrap_or_default(),
                )
            })
            .collect()
    }

    /// Valid allows, plus C0006 for every invalid one.
    fn collect(components: &[Component]) -> (Vec<ActiveAllow<'_>>, Vec<Diagnostic>) {
        let mut active = Vec::new();
        let mut invalid = Vec::new();
        for component in components {
            let Some(intent) = component.intent() else {
                continue;
            };
            for (entry, line) in intent.allows {
                match Self::validate(&entry) {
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

    fn validate(entry: &AllowEntry) -> Result<Code, String> {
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
                    })
                    .collect(),
                ..ConnorFolderMeta::default()
            }),
            spec: None,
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
        let out = AllowHelpers::apply(&components, vec![finding(Code::C0004, "a", "b")]);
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
        let out = AllowHelpers::apply(&components, raw.clone());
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
        let out = AllowHelpers::apply(&components, vec![finding(Code::C0004, "a", "b")]);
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
        let out = AllowHelpers::apply(&components, vec![finding(Code::C0001, ".", "vendor/x")]);
        assert!(out.is_empty(), "{out:?}");
    }
}
