//! A model's changes to a component that wait for the user: new `unverified` statements and
//! a new summary (the spec's `purpose`, or `oneLiner` in `.connor.jsonc` when the folder has
//! no spec). Nothing is written until the user accepts.

use std::path::Path;

use super::parser::SpecParser;
use super::{SPEC_FILE, SpecEditor, StatementProposal, StatementWriter};
use crate::error::BackendError;
use crate::scope::{AtomicFile, ConnorMetaLock, META_FILE, ScopeHelpers};

/// The summary a model proposed, with the one there now.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PurposeChange {
    /// The summary now; `None` when there is none.
    pub old: Option<String>,
    pub new: String,
    /// The repo-relative file it goes into: the `purpose` of `.connor.md`, or `oneLiner`
    /// of `.connor.jsonc` when the folder has no spec.
    pub file: String,
}

impl StatementWriter {
    /// What a chart revise or refresh would change: the new statements (as
    /// [`StatementWriter::preview`]) and a summary that differs from the current one (the
    /// spec's `purpose`, or `oneLiner` in `.connor.jsonc` when the folder has no spec).
    /// `None` when nothing would change.
    pub fn review(
        workspace_root: &Path,
        folder: &str,
        statements: &[String],
        reason: &str,
        purpose: &str,
    ) -> Result<Option<StatementProposal>, BackendError> {
        let change = Self::purpose_change(workspace_root, folder, purpose)?;
        let proposal = Self::preview(workspace_root, folder, statements, reason)?;
        Ok(match (proposal, change) {
            (None, None) => None,
            (Some(mut proposal), change) => {
                proposal.purpose = change;
                Some(proposal)
            }
            (None, Some(change)) => {
                let folder = ScopeHelpers::normalize_rel_folder(folder);
                Some(StatementProposal {
                    path: change.file.clone(),
                    folder,
                    statements: Vec::new(),
                    lines: Vec::new(),
                    reason: format!(
                        "`{}` defines the component; changes need approval\nChanges: the summary",
                        change.file
                    ),
                    purpose: Some(change),
                })
            }
        })
    }

    /// Writes an accepted summary: the `purpose` of the spec, or `oneLiner` of
    /// `.connor.jsonc` when the folder has no spec. False when the text is empty or the spec
    /// does not parse (nothing is written).
    pub fn set_purpose(
        workspace_root: &Path,
        folder: &str,
        purpose: &str,
    ) -> Result<bool, BackendError> {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let path = workspace_root.join(&folder).join(SPEC_FILE);
        if purpose.trim().is_empty() {
            return Ok(false);
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            let lock = ConnorMetaLock::acquire(workspace_root, &folder)?;
            let mut meta = lock.read()?.unwrap_or_default();
            meta.one_liner = Some(purpose.trim().to_string());
            lock.save(&meta)?;
            return Ok(true);
        };
        if SpecParser::parse(&text, &folder).is_err() {
            return Ok(false);
        }
        if let Some(edited) = SpecEditor::set_purpose(&text, &folder, purpose.trim()) {
            AtomicFile::write(&path, edited.as_bytes()).map_err(|source| BackendError::Io {
                path: path.display().to_string(),
                source,
            })?;
        }
        Ok(true)
    }

    /// True when `<folder>/.connor.md` exists and parses: its `purpose` is the summary.
    pub fn has_spec(workspace_root: &Path, folder: &str) -> bool {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        std::fs::read_to_string(workspace_root.join(&folder).join(SPEC_FILE))
            .is_ok_and(|text| SpecParser::parse(&text, &folder).is_ok())
    }

    pub(super) fn spec_path(folder: &str) -> String {
        if folder == "." {
            SPEC_FILE.to_string()
        } else {
            format!("{folder}/{SPEC_FILE}")
        }
    }

    fn purpose_change(
        workspace_root: &Path,
        folder: &str,
        purpose: &str,
    ) -> Result<Option<PurposeChange>, BackendError> {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let new = purpose.trim();
        let (old, file) = if let Ok(text) =
            std::fs::read_to_string(workspace_root.join(&folder).join(SPEC_FILE))
        {
            // A spec that does not parse is left alone.
            let Ok(spec) = SpecParser::parse(&text, &folder) else {
                return Ok(None);
            };
            (spec.purpose, Self::spec_path(&folder))
        } else {
            let meta = ScopeHelpers::read_connor_meta(workspace_root, &folder)?;
            let file = if folder == "." {
                META_FILE.to_string()
            } else {
                format!("{folder}/{META_FILE}")
            };
            (meta.and_then(|m| m.one_liner), file)
        };
        Ok(
            (!new.is_empty() && old.as_deref() != Some(new)).then(|| PurposeChange {
                old,
                new: new.to_string(),
                file,
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::spec::{MODEL_REASON, StatementWriter};

    #[test]
    fn a_new_purpose_waits_and_is_written_when_accepted() {
        let dir = crate::scope::TestRepo::new("purpose-review");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(
            dir.join("a/.connor.md"),
            "```connor\ncomponent a\npurpose \"Old\"\n```\n",
        )
        .unwrap();
        let none: [String; 0] = [];
        assert!(
            StatementWriter::review(&dir, "a", &none, MODEL_REASON, "Old")
                .unwrap()
                .is_none(),
            "an unchanged purpose is no change"
        );
        let proposal = StatementWriter::review(&dir, "a", &none, MODEL_REASON, " New ")
            .unwrap()
            .unwrap();
        let change = proposal.purpose.unwrap();
        assert_eq!(
            (change.old.as_deref(), change.new.as_str()),
            (Some("Old"), "New")
        );
        assert!(proposal.lines.is_empty());
        let text = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert!(text.contains("purpose \"Old\""), "nothing written: {text}");

        let lines = ["Saves once".to_string()];
        let both = StatementWriter::review(&dir, "a", &lines, MODEL_REASON, "New")
            .unwrap()
            .unwrap();
        assert_eq!(both.statements, ["Saves once"]);
        assert!(both.purpose.is_some());

        assert!(StatementWriter::set_purpose(&dir, "a", "New").unwrap());
        let text = std::fs::read_to_string(dir.join("a/.connor.md")).unwrap();
        assert!(text.contains("purpose \"New\""), "{text}");
        assert!(StatementWriter::has_spec(&dir, "a"));
        assert!(!StatementWriter::has_spec(&dir, "b"));
    }

    #[test]
    fn without_a_spec_the_summary_is_the_jsonc_one_liner_and_waits_too() {
        let dir = crate::scope::TestRepo::new("one-liner-review");
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(
            dir.join("b/.connor.jsonc"),
            r#"{ "title": "B", "oneLiner": "Old" }"#,
        )
        .unwrap();
        let none: [String; 0] = [];
        let proposal = StatementWriter::review(&dir, "b", &none, MODEL_REASON, "New")
            .unwrap()
            .unwrap();
        let change = proposal.purpose.unwrap();
        assert_eq!(
            (
                change.old.as_deref(),
                change.new.as_str(),
                change.file.as_str()
            ),
            (Some("Old"), "New", "b/.connor.jsonc")
        );
        let meta = || {
            crate::scope::ScopeHelpers::read_connor_meta(&dir, "b")
                .unwrap()
                .unwrap()
        };
        assert_eq!(meta().one_liner.as_deref(), Some("Old"), "nothing written");
        assert!(StatementWriter::set_purpose(&dir, "b", "New").unwrap());
        assert_eq!(meta().one_liner.as_deref(), Some("New"));
        assert_eq!(meta().title.as_deref(), Some("B"), "other fields kept");
        assert!(!dir.join("b/.connor.md").exists());
    }
}
