//! `connor check` for one component: `/check [component]` in the TUI and web, and
//! `GET /api/check?component=…`. Every stage runs; only the component's findings are kept.

use std::path::Path;

use super::deps::DependencyHelpers;
use super::{CheckHelpers, CheckMode, CheckReport, Diagnostic};
use crate::api::ApiHelpers;
use crate::error::BackendError;
use crate::scip::{ScipGraph, ScipIndex};
use crate::scope::ScopeHelpers;

/// Which component to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckTarget {
    /// The component that holds this folder (a thread's scope); the root when none does.
    Holding(String),
    /// This component folder; an error when it has no `.connor.jsonc`.
    Named(String),
}

/// The findings of one component (and the components inside it).
#[derive(Clone, Debug)]
pub struct ComponentFindings {
    pub component: String,
    pub diagnostics: Vec<Diagnostic>,
    /// How each SCIP index was obtained.
    pub index: Vec<crate::scip::IndexStatus>,
    /// The verdicts of this component's claims (and the components inside it).
    pub claims: Vec<super::Claim>,
    /// Indexes of the whole run whose indexer is not installed.
    pub not_indexed: Vec<super::NotIndexed>,
}

/// The components a set of changed files touches, and their findings.
#[derive(Clone, Debug)]
pub struct TouchedFindings {
    /// Component folders, sorted.
    pub components: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

/// A dependency between two components found in the code index, with its first evidence
/// and how many references carry it (an agent's scope pack, #724).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeEdge {
    pub from: String,
    pub to: String,
    /// Repo-relative file of the first reference.
    pub file: String,
    pub line: Option<usize>,
    /// Short reason, e.g. "calls `hello()`".
    pub via: String,
    /// References from `from` to `to` (at least 1).
    pub refs: usize,
}

impl CheckHelpers {
    /// The component dependencies in `graph` between `folders`, as `connor check` counts
    /// them from SCIP references (no indexer runs and `cargo metadata` is not read): one
    /// per pair, sorted, with the first reference by file and line.
    pub fn code_edges(graph: &ScipGraph, folders: &[&str]) -> Vec<CodeEdge> {
        let mut out: Vec<CodeEdge> = Vec::new();
        for edge in DependencyHelpers::scip_edges(folders, graph) {
            match out
                .iter_mut()
                .find(|e| e.from == edge.from && e.to == edge.to)
            {
                Some(known) => known.refs += 1,
                None => out.push(CodeEdge {
                    from: edge.from,
                    to: edge.to,
                    file: edge.file,
                    line: edge.line,
                    via: edge.via,
                    refs: 1,
                }),
            }
        }
        out.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
        out
    }

    /// The public items of `component` in `graph` (`connor api` rules: Rust `pub` items,
    /// TypeScript exports), as `(kind, parent, name, signature)`, sorted.
    pub fn public_items(
        workspace_root: &Path,
        graph: &ScipGraph,
        folders: &[&str],
        component: &str,
    ) -> Vec<(String, String, String, String)> {
        ApiHelpers::surface(workspace_root, graph, folders)
            .components
            .remove(component)
            .unwrap_or_default()
            .into_iter()
            .map(|item| (item.kind, item.path, item.name, item.signature))
            .collect()
    }

    /// Blocking: the findings of the stages that need no index (metadata and intent) about
    /// the target component and the components inside it.
    pub fn findings_without_index(
        workspace_root: &Path,
        target: &CheckTarget,
    ) -> Result<ComponentFindings, BackendError> {
        let report = Self::run_without_index(workspace_root)?;
        Self::component_findings(report, target)
    }

    /// Blocking: runs every stage, then keeps the findings of the target component.
    pub fn run_component(
        workspace_root: &Path,
        scip: &ScipIndex,
        target: &CheckTarget,
    ) -> Result<ComponentFindings, BackendError> {
        let report = Self::run(workspace_root, scip, CheckMode::AllStages)?;
        Self::component_findings(report, target)
    }

    /// The target's findings from a full report.
    pub fn component_findings(
        report: CheckReport,
        target: &CheckTarget,
    ) -> Result<ComponentFindings, BackendError> {
        let folders: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        let component = Self::resolve_target(&folders, target)?;
        let diagnostics = report
            .diagnostics
            .into_iter()
            .filter(|d| Self::is_about(d, &component))
            .collect();
        let claims = report
            .claims
            .into_iter()
            .filter(|c| Self::inside(&c.component, &component))
            .collect();
        Ok(ComponentFindings {
            component,
            diagnostics,
            index: report.index,
            claims,
            not_indexed: report.not_indexed,
        })
    }

    /// The components that hold `files` (repo-relative; deepest component, `.` when none)
    /// and the findings about them (`/review`). Components keep catalog order.
    pub fn touched_findings(report: CheckReport, files: &[String]) -> TouchedFindings {
        let folders: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        let mut components: Vec<String> = files
            .iter()
            .map(|file| Self::holder(&folders, file))
            .collect();
        components.sort();
        components.dedup();
        let diagnostics = report
            .diagnostics
            .into_iter()
            .filter(|d| {
                let owner = d.component.as_deref().unwrap_or(d.file.as_str());
                components.contains(&Self::holder(&folders, owner))
            })
            .collect();
        TouchedFindings {
            components,
            diagnostics,
        }
    }

    fn resolve_target(components: &[&str], target: &CheckTarget) -> Result<String, BackendError> {
        match target {
            CheckTarget::Holding(folder) => Ok(Self::holder(components, folder)),
            CheckTarget::Named(name) => {
                let folder = ScopeHelpers::normalize_rel_folder(name);
                if components.contains(&folder.as_str()) {
                    Ok(folder)
                } else {
                    Err(BackendError::NotFound {
                        item: format!("component `{folder}` (no `.connor.jsonc` there)"),
                    })
                }
            }
        }
    }

    /// The deepest component folder that holds `folder`; `.` when none does.
    pub(super) fn holder(components: &[&str], folder: &str) -> String {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        components
            .iter()
            .filter(|c| Self::inside(&folder, c))
            .max_by_key(|c| if **c == "." { 0 } else { c.len() + 1 })
            .map_or_else(|| ".".to_string(), |c| (*c).to_string())
    }

    /// A finding about `component` or a component inside it (by its component, else
    /// by its file).
    fn is_about(diagnostic: &Diagnostic, component: &str) -> bool {
        let owner = diagnostic
            .component
            .as_deref()
            .unwrap_or(diagnostic.file.as_str());
        Self::inside(owner, component)
    }

    fn inside(path: &str, folder: &str) -> bool {
        folder == "." || path == folder || path.starts_with(&format!("{folder}/"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Code, Stage};
    use super::*;

    fn finding(file: &str, component: Option<&str>) -> Diagnostic {
        Diagnostic {
            file: file.into(),
            line: Some(1),
            code: Code::C0003,
            message: "m".into(),
            help: None,
            component: component.map(str::to_string),
            target: None,
            stage: Stage::Intent,
        }
    }

    #[test]
    fn holder_is_the_deepest_component() {
        let components = [".", "apps", "apps/cli", "apps/client"];
        assert_eq!(
            CheckHelpers::holder(&components, "apps/cli/src/tui"),
            "apps/cli"
        );
        assert_eq!(CheckHelpers::holder(&components, "apps/clix"), "apps");
        assert_eq!(CheckHelpers::holder(&components, "docs"), ".");
        assert_eq!(CheckHelpers::holder(&["apps"], "docs"), ".");
    }

    #[test]
    fn findings_keep_the_component_and_its_children() {
        assert!(CheckHelpers::is_about(
            &finding("x", Some("apps/cli")),
            "apps"
        ));
        assert!(CheckHelpers::is_about(
            &finding("apps/cli/.connor.md", None),
            "apps/cli"
        ));
        assert!(!CheckHelpers::is_about(
            &finding("apps/client/a.rs", None),
            "apps/cli"
        ));
        assert!(!CheckHelpers::is_about(
            &finding("apps/cli/a", Some("apps/backend")),
            "apps/cli"
        ));
        assert!(CheckHelpers::is_about(
            &finding("x", Some("apps/backend")),
            "."
        ));
    }

    #[test]
    fn named_target_must_be_a_component() {
        let components = [".", "apps/cli"];
        assert_eq!(
            CheckHelpers::resolve_target(&components, &CheckTarget::Named("apps/cli/".into()))
                .unwrap(),
            "apps/cli"
        );
        assert!(matches!(
            CheckHelpers::resolve_target(&components, &CheckTarget::Named("apps".into())),
            Err(BackendError::NotFound { .. })
        ));
    }

    #[test]
    fn component_findings_filter_a_real_report() {
        let root = crate::scope::TestRepo::new("check-scoped");
        for dir in ["a", "b"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join(crate::scope::META_FILE), "{ broken").unwrap();
        }
        std::fs::write(root.join(crate::scope::META_FILE), "{}").unwrap();
        let report =
            CheckHelpers::run(&root, &ScipIndex::new(), CheckMode::FirstFailingStage).unwrap();
        assert!(report.diagnostics.iter().any(|d| d.file.starts_with("b/")));
        let only_a =
            CheckHelpers::component_findings(report, &CheckTarget::Holding("a/x".into())).unwrap();
        assert_eq!(only_a.component, "a");
        assert!(!only_a.diagnostics.is_empty());
        assert!(only_a.diagnostics.iter().all(|d| d.file.starts_with("a/")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
