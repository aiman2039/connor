//! Saved work in `.connor-state`: range analyses and passed reviews, by content. A later
//! run asks only about what changed.

use std::collections::BTreeSet;
use std::path::PathBuf;

use connor_backend::scope::AtomicFile;
use serde_json::{Value, json};

use super::Analysis;
use super::verify::Target;
use crate::contracts::hash;

/// Source ranges in one review request.
const REVIEW_RANGES: usize = 8;
/// Source bytes in one review request.
const REVIEW_BYTES: usize = 100_000;

impl Analysis<'_> {
    fn state_file(&self, name: &str) -> Result<PathBuf, String> {
        let dir = self.root.join(".connor-state");
        let file = dir.join(name);
        if dir.is_symlink() || file.is_symlink() {
            return Err("unsafe checkpoint path".into());
        }
        Ok(file)
    }

    pub(super) fn read_state(&self, name: &str) -> Result<Option<Value>, String> {
        Ok(std::fs::read(self.state_file(name)?)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    pub(super) fn write_state(&self, name: &str, value: &Value) -> Result<(), String> {
        if self.dry_run {
            return Ok(());
        }
        let file = self.state_file(name)?;
        std::fs::create_dir_all(self.root.join(".connor-state"))
            .and_then(|()| AtomicFile::write(&file, value.to_string().as_bytes()))
            .map_err(|e| format!("cannot save progress: {e}"))
    }

    /// The hash of a range without its line numbers: an edit above it does not change it.
    pub(super) fn range_key(chunk: &str) -> String {
        let (head, text) = chunk.split_once('\n').unwrap_or((chunk, ""));
        let file = head.rsplit_once(':').map_or(head, |(file, _)| file);
        hash(&format!("v2:{file}\n{text}"))
    }

    /// The saved review of this exact contract: the evidence and the ranges it passed.
    pub(super) fn saved_review(
        &self,
        target: &Target<'_>,
    ) -> Result<(String, BTreeSet<String>), String> {
        let saved = self
            .read_state(&format!("review-{}.json", target.key()))?
            .unwrap_or_default();
        Ok((
            saved["evidence"].as_str().unwrap_or_default().to_string(),
            serde_json::from_value(saved["passed"].clone()).unwrap_or_default(),
        ))
    }

    /// The requests for the ranges that no passed review covers. One request without a
    /// range: only the inventory changed (a removed file, a dependency).
    pub(super) fn unreviewed<'a>(
        &self,
        target: &Target<'a>,
    ) -> Result<Vec<Vec<&'a String>>, String> {
        if self.steer.note(target.folder).is_some() {
            // What passed before says nothing about the owner's note.
            return Ok(Self::all_groups(target));
        }
        let (evidence, passed) = self.saved_review(target)?;
        let missing: Vec<&String> = target
            .part
            .chunks
            .iter()
            .filter(|chunk| !passed.contains(&Self::range_key(chunk)))
            .collect();
        if !missing.is_empty() {
            return Ok(Self::review_groups(&missing));
        }
        if evidence == target.evidence_key() {
            return Ok(Vec::new());
        }
        Ok(vec![Vec::new()])
    }

    /// The requests for every range; one without a range when there is none.
    pub(super) fn all_groups<'a>(target: &Target<'a>) -> Vec<Vec<&'a String>> {
        let chunks: Vec<&String> = target.part.chunks.iter().collect();
        let mut groups = Self::review_groups(&chunks);
        if groups.is_empty() {
            groups.push(Vec::new());
        }
        groups
    }

    /// Splits ranges into requests of a limited size.
    pub(super) fn review_groups<'a>(chunks: &[&'a String]) -> Vec<Vec<&'a String>> {
        let mut groups: Vec<Vec<&String>> = Vec::new();
        let mut bytes = 0;
        for chunk in chunks {
            match groups.last_mut() {
                Some(group)
                    if group.len() < REVIEW_RANGES && bytes + chunk.len() <= REVIEW_BYTES =>
                {
                    group.push(chunk);
                    bytes += chunk.len();
                }
                _ => {
                    groups.push(vec![chunk]);
                    bytes = chunk.len();
                }
            }
        }
        groups
    }

    /// Saves that the contract passed against these ranges.
    pub(super) fn pass(
        &self,
        target: &Target<'_>,
        ranges: impl IntoIterator<Item = String>,
    ) -> Result<(), String> {
        let _saving = Self::lock(&self.trouble.saving);
        let (old, mut passed) = self.saved_review(target)?;
        passed.extend(ranges);
        let complete = target
            .part
            .chunks
            .iter()
            .all(|chunk| passed.contains(&Self::range_key(chunk)));
        let evidence = if complete { target.evidence_key() } else { old };
        self.write_state(
            &format!("review-{}.json", target.key()),
            &json!({ "evidence": evidence, "passed": passed }),
        )
    }
}
