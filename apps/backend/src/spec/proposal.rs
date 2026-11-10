//! A model's changes to a spec that wait for the user: new `unverified` statements and a
//! new `purpose`. Nothing is written until the user accepts.

use std::path::Path;

use super::parser::SpecParser;
use super::{SPEC_FILE, SpecEditor, StatementProposal, StatementWriter};
use crate::error::BackendError;
use crate::scope::{AtomicFile, ScopeHelpers};

/// The `purpose` line a model proposed, with the one in the spec now.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PurposeChange {
    /// The `purpose` now; `None` when the spec has none.
    pub old: Option<String>,
    pub new: String,
}

impl StatementWriter {
    /// What a chart revise or refresh would change in `<folder>/.connor.md`: the new
    /// statements (as [`StatementWriter::preview`]) and a `purpose` that differs from the
    /// spec's. `None` when nothing would change. A folder without a spec has no purpose
    /// to change (its summary is `oneLiner` in `.connor.jsonc`).
    pub fn review(
        workspace_root: &Path,
        folder: &str,
        statements: &[String],
        reason: &str,
        purpose: &str,
    ) -> Result<Option<StatementProposal>, BackendError> {
        let change = Self::purpose_change(workspace_root, folder, purpose);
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
                    path: Self::spec_path(&folder),
                    folder,
                    statements: Vec::new(),
                    lines: Vec::new(),
                    reason: format!(
                        "`{SPEC_FILE}` defines the component; changes need approval\nChanges: purpose"
                    ),
                    purpose: Some(change),
                })
            }
        })
    }

    /// Writes an accepted `purpose` into the spec. False when the folder has no spec that
    /// parses (nothing is written) or the text is empty.
    pub fn set_purpose(
        workspace_root: &Path,
        folder: &str,
        purpose: &str,
    ) -> Result<bool, BackendError> {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let path = workspace_root.join(&folder).join(SPEC_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(false);
        };
        if SpecParser::parse(&text, &folder).is_err() || purpose.trim().is_empty() {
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

    fn purpose_change(workspace_root: &Path, folder: &str, purpose: &str) -> Option<PurposeChange> {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let text = std::fs::read_to_string(workspace_root.join(&folder).join(SPEC_FILE)).ok()?;
        let spec = SpecParser::parse(&text, &folder).ok()?;
        let new = purpose.trim();
        (!new.is_empty() && spec.purpose.as_deref() != Some(new)).then(|| PurposeChange {
            old: spec.purpose.clone(),
            new: new.to_string(),
        })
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
        assert!(!StatementWriter::set_purpose(&dir, "b", "New").unwrap());
        assert!(StatementWriter::has_spec(&dir, "a"));
        assert!(!StatementWriter::has_spec(&dir, "b"));
    }
}
