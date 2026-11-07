//! `/components` and `/spec`: the components with their title and one-liner, and the
//! `.connor.md` problems of one component. Only `.connor.jsonc` and `.connor.md` files
//! are read (no indexers, no `cargo`), so this is fast enough for a picker.

use std::path::Path;

use serde::Serialize;

use super::components::ComponentHelpers;
use super::{CheckHelpers, Diagnostic};
use crate::error::BackendError;
use crate::scope::META_FILE;
use crate::spec::SPEC_FILE;

/// One component for `/components`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentSummary {
    /// Repo-relative folder, `.` for the root.
    pub folder: String,
    pub title: Option<String>,
    pub one_liner: Option<String>,
    /// Repo-relative path of its `.connor.md`; `None` when it has none.
    pub spec_file: Option<String>,
    /// Findings in its `.connor.jsonc` and `.connor.md` files (C0002, C0008). The
    /// dependency and API stages of `connor check` are not counted here.
    pub file_findings: usize,
}

impl CheckHelpers {
    /// Blocking: every folder with a `.connor.jsonc`, sorted by folder.
    pub fn component_list(workspace_root: &Path) -> Result<Vec<ComponentSummary>, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        let mut list: Vec<ComponentSummary> = loaded
            .components
            .iter()
            .map(|c| {
                let own = [
                    ComponentHelpers::rel_file(&c.folder, META_FILE),
                    ComponentHelpers::rel_file(&c.folder, SPEC_FILE),
                ];
                let spec_file = ComponentHelpers::rel_file(&c.folder, SPEC_FILE);
                ComponentSummary {
                    folder: c.folder.clone(),
                    title: c.meta.as_ref().and_then(|m| m.title.clone()),
                    one_liner: c.meta.as_ref().and_then(|m| m.one_liner.clone()),
                    spec_file: workspace_root
                        .join(&spec_file)
                        .is_file()
                        .then_some(spec_file),
                    file_findings: loaded
                        .diagnostics
                        .iter()
                        .filter(|d| own.contains(&d.file))
                        .count(),
                }
            })
            .collect();
        list.sort_by(|a, b| a.folder.cmp(&b.folder));
        Ok(list)
    }

    /// The deepest component in `list` that holds `folder` (a thread's scope); `.` when
    /// none does.
    pub fn holding_component(list: &[ComponentSummary], folder: &str) -> String {
        let folders: Vec<&str> = list.iter().map(|c| c.folder.as_str()).collect();
        Self::holder(&folders, folder)
    }

    /// Blocking: the C0008 findings of `<folder>/.connor.md` (`/spec edit` reports them
    /// after the editor closes). An error when the file cannot be read.
    pub fn spec_findings(
        workspace_root: &Path,
        folder: &str,
    ) -> Result<Vec<Diagnostic>, BackendError> {
        let mut diagnostics = Vec::new();
        ComponentHelpers::load_spec(workspace_root, folder, &mut diagnostics)?;
        Ok(diagnostics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_components_with_titles_spec_files_and_file_findings() {
        let dir = std::env::temp_dir().join(format!("connor-list-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in [
            (
                ".connor.jsonc",
                r#"{ "title": "Root", "oneLiner": "the root" }"#,
            ),
            (
                "a/.connor.jsonc",
                r#"{ "title": "A", "oneLiner": "the a" }"#,
            ),
            (
                "a/.connor.md",
                "# A\n\n```connor\ncomponent a\npurpose \"x\"\nbogus line\n```\n",
            ),
            ("a/b/.connor.jsonc", "{ broken"),
            ("c/x.txt", "not a component"),
        ] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let list = CheckHelpers::component_list(&dir).unwrap();
        let folders: Vec<&str> = list.iter().map(|c| c.folder.as_str()).collect();
        assert_eq!(folders, [".", "a", "a/b"]);
        assert_eq!(list[0].title.as_deref(), Some("Root"));
        assert_eq!(list[0].spec_file, None);
        assert_eq!(list[1].one_liner.as_deref(), Some("the a"));
        assert_eq!(list[1].spec_file.as_deref(), Some("a/.connor.md"));
        assert_eq!(list[1].file_findings, 1, "{list:?}");
        assert_eq!(list[2].title, None);
        assert_eq!(list[2].file_findings, 1);

        assert_eq!(CheckHelpers::holding_component(&list, "a/b/c"), "a/b");
        assert_eq!(CheckHelpers::holding_component(&list, "a/x"), "a");
        assert_eq!(CheckHelpers::holding_component(&list, "c"), ".");

        let findings = CheckHelpers::spec_findings(&dir, "a").unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, super::super::Code::C0008);
        assert_eq!(findings[0].line, Some(6));
        assert!(CheckHelpers::spec_findings(&dir, "c").is_err());
    }
}
