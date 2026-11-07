//! `connor check`: verifies a repo against Connor's component rules.
//!
//! A component is a folder with a `.connor` file. Every finding is an error.

mod components;
mod diagnostic;

use std::path::Path;

pub use components::Component;
use components::ComponentHelpers;
pub use diagnostic::{Code, Diagnostic};

use crate::error::BackendError;

/// Result of one check run. Both lists are sorted, so output is deterministic.
#[derive(Clone, Debug)]
pub struct CheckReport {
    pub components: Vec<Component>,
    pub diagnostics: Vec<Diagnostic>,
}

pub struct CheckHelpers;

impl CheckHelpers {
    /// Blocking: walks the repo and reads every `.connor` file.
    pub fn run(workspace_root: &Path) -> Result<CheckReport, BackendError> {
        let folders = ComponentHelpers::scan(workspace_root)?;
        let mut diagnostics = ComponentHelpers::missing_connor(&folders);
        let loaded = ComponentHelpers::load(workspace_root, &folders)?;
        diagnostics.extend(loaded.diagnostics);
        diagnostics.sort();
        Ok(CheckReport {
            components: loaded.components,
            diagnostics,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const VALID: &str = "// meta\n{ \"title\": \"T\", \"oneLiner\": \"O\" }\n";

    fn fixture(files: &[(&str, &str)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-check-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, content) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        dir
    }

    fn codes(report: &CheckReport) -> Vec<(Code, &str, Option<usize>)> {
        report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.file.as_str(), d.line))
            .collect()
    }

    #[test]
    fn clean_repo_has_no_findings() {
        let dir = fixture(&[
            (".connor", VALID),
            ("Cargo.toml", "[workspace]\n"),
            ("crates/a/.connor", VALID),
            ("crates/a/Cargo.toml", "[package]\n"),
            ("crates/a/src/lib.rs", ""),
        ]);
        let report = CheckHelpers::run(&dir).unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        let folders: Vec<&str> = report
            .components
            .iter()
            .map(|c| c.folder.as_str())
            .collect();
        assert_eq!(folders, [".", "crates/a"]);
        assert!(report.components.iter().all(|c| c.meta.is_some()));
    }

    #[test]
    fn manifest_without_connor_is_c0001() {
        let dir = fixture(&[
            (".connor", VALID),
            ("crates/b/Cargo.toml", "[package]\n"),
            ("web/package.json", "{}"),
        ]);
        let report = CheckHelpers::run(&dir).unwrap();
        assert_eq!(
            codes(&report),
            [
                (Code::C0001, "crates/b/Cargo.toml", None),
                (Code::C0001, "web/package.json", None),
            ]
        );
    }

    #[test]
    fn skipped_and_ignored_folders_are_not_checked() {
        let dir = fixture(&[
            (".connor", VALID),
            (".gitignore", "/generated\n"),
            ("generated/Cargo.toml", "[package]\n"),
            ("target/debug/Cargo.toml", "[package]\n"),
            ("web/node_modules/x/package.json", "{}"),
            (".hidden/Cargo.toml", "[package]\n"),
        ]);
        let report = CheckHelpers::run(&dir).unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn invalid_jsonc_is_c0002_with_line() {
        let dir = fixture(&[(".connor", "{\n  \"title\": \"T\",\n  \"oneLiner\": ,\n}\n")]);
        let report = CheckHelpers::run(&dir).unwrap();
        assert_eq!(codes(&report), [(Code::C0002, ".connor", Some(3))]);
        assert!(report.components[0].meta.is_none());
    }

    #[test]
    fn wrong_field_type_is_c0002() {
        let dir = fixture(&[(".connor", "{ \"title\": 5, \"oneLiner\": \"O\" }")]);
        let report = CheckHelpers::run(&dir).unwrap();
        assert_eq!(codes(&report), [(Code::C0002, ".connor", None)]);
    }

    #[test]
    fn missing_or_blank_fields_are_c0002() {
        let dir = fixture(&[
            (".connor", "{ \"title\": \"  \" }"),
            ("empty/.connor", "// only a comment\n"),
        ]);
        let report = CheckHelpers::run(&dir).unwrap();
        let messages: Vec<(&str, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.file.as_str(), d.message.as_str()))
            .collect();
        assert_eq!(
            messages,
            [
                (".connor", "missing required field `oneLiner`"),
                (".connor", "missing required field `title`"),
                ("empty/.connor", "missing required field `oneLiner`"),
                ("empty/.connor", "missing required field `title`"),
            ]
        );
    }

    #[test]
    fn output_is_deterministic() {
        let files = [
            (".connor", "{}"),
            ("z/Cargo.toml", "[package]\n"),
            ("a/package.json", "{}"),
            ("m/.connor", "{"),
        ];
        let first = CheckHelpers::run(&fixture(&files)).unwrap().diagnostics;
        let second = CheckHelpers::run(&fixture(&files)).unwrap().diagnostics;
        assert_eq!(first, second);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(first, sorted);
    }
}
