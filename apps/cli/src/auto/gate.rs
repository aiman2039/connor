//! The check that decides what a `connor init --auto` run keeps (#596): a spec line is
//! kept only when `connor check` (all stages) gives no finding that it did not give
//! without the line. A line that causes a finding is dropped, never excused. The repair
//! loop (#597) also removes lines the run wrote, only when that repairs a finding.

use std::collections::BTreeMap;
use std::path::Path;

use connor_backend::check::{CheckHelpers, CheckMode, Code, Diagnostic};
use connor_backend::init::SectionHelpers;
use connor_backend::scip::ScipIndex;
use connor_backend::spec::{Spec, SpecEditor, SpecMarkdown, SpecParser};

use super::Draft;

/// Lines for one component's spec block.
#[derive(Clone, Debug)]
pub struct LineSet {
    pub folder: String,
    pub lines: Vec<String>,
}

/// What the gate did with a set of lines.
#[derive(Debug, Default)]
pub struct GateOutcome {
    /// `<folder>: <line>`.
    pub kept: Vec<String>,
    /// `<folder>: <line>: <why>`.
    pub dropped: Vec<String>,
}

/// One finding without its line number (added lines move the lines after them).
type Key = (Code, String, String, Option<String>, Option<String>);

pub struct Gate<'a> {
    pub root: &'a Path,
    pub scip: &'a ScipIndex,
}

impl Gate<'_> {
    /// Every finding of `connor check` (all stages) on the draft's specs, with each of
    /// `candidates` in place of its component's spec.
    pub fn findings(&self, draft: &Draft, candidates: &[Spec]) -> Result<Vec<Diagnostic>, String> {
        let mut specs = draft.specs();
        specs.retain(|s| !candidates.iter().any(|c| c.component == s.component));
        specs.extend(candidates.iter().cloned());
        CheckHelpers::run_overlay(self.root, self.scip, CheckMode::AllStages, &specs)
            .map(|report| report.diagnostics)
            .map_err(|e| e.to_string())
    }

    /// The findings of `after` that `before` does not have (each counted).
    pub fn new_findings<'d>(before: &[Diagnostic], after: &'d [Diagnostic]) -> Vec<&'d Diagnostic> {
        let mut known: BTreeMap<Key, usize> = BTreeMap::new();
        for d in before {
            *known.entry(Self::key(d)).or_default() += 1;
        }
        after
            .iter()
            .filter(|d| match known.get_mut(&Self::key(d)) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    false
                }
                _ => true,
            })
            .collect()
    }

    /// Adds each set's lines to its spec block and keeps those the check accepts: first all
    /// sets together, then each set alone, then line by line. `findings` holds the current
    /// findings and is updated with each kept change. Every line must already be screened.
    pub fn add(
        &self,
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
        sets: &[LineSet],
    ) -> Result<GateOutcome, String> {
        let mut outcome = GateOutcome::default();
        let sets: Vec<&LineSet> = sets.iter().filter(|s| !s.lines.is_empty()).collect();
        if sets.is_empty() {
            return Ok(outcome);
        }
        if sets.len() > 1 && self.accepts(draft, findings, &sets)? {
            for set in sets {
                Self::commit(self.root, draft, set, &mut outcome)?;
            }
            return Ok(outcome);
        }
        for set in sets {
            if self.accepts(draft, findings, &[set])? {
                Self::commit(self.root, draft, set, &mut outcome)?;
                continue;
            }
            for line in &set.lines {
                let one = LineSet {
                    folder: set.folder.clone(),
                    lines: vec![line.clone()],
                };
                match self.reason(draft, findings, &one)? {
                    None => Self::commit(self.root, draft, &one, &mut outcome)?,
                    Some(why) => outcome
                        .dropped
                        .push(format!("{}: {line}: {why}", set.folder)),
                }
            }
        }
        Ok(outcome)
    }

    /// True when the check gives no new finding with `sets` added; then `findings` is
    /// the check's new list.
    fn accepts(
        &self,
        draft: &Draft,
        findings: &mut Vec<Diagnostic>,
        sets: &[&LineSet],
    ) -> Result<bool, String> {
        let mut candidates = Vec::new();
        for set in sets {
            match Self::edited(draft, set) {
                Some((_, spec)) => candidates.push(spec),
                None => return Ok(false),
            }
        }
        let after = self.findings(draft, &candidates)?;
        let ok = Self::new_findings(findings, &after).is_empty();
        if ok {
            *findings = after;
        }
        Ok(ok)
    }

    /// Why the check does not accept `set` (its first new finding); `None` when it does,
    /// and then `findings` is the check's new list.
    fn reason(
        &self,
        draft: &Draft,
        findings: &mut Vec<Diagnostic>,
        set: &LineSet,
    ) -> Result<Option<String>, String> {
        let Some((_, spec)) = Self::edited(draft, set) else {
            return Ok(Some(
                "it does not parse with the lines kept before it".to_string(),
            ));
        };
        let after = self.findings(draft, std::slice::from_ref(&spec))?;
        let new = Self::new_findings(findings, &after);
        if let Some(first) = new.first() {
            return Ok(Some(format!(
                "`connor check` fails with it: [{}] {}",
                first.code, first.message
            )));
        }
        *findings = after;
        Ok(None)
    }

    /// Removes `lines` (block lines, trimmed) from the folder's spec when the check then
    /// has fewer findings and no new one; else why not. The caller decides which lines
    /// may go (only lines the run wrote).
    pub fn remove(
        &self,
        draft: &mut Draft,
        findings: &mut Vec<Diagnostic>,
        folder: &str,
        lines: &[String],
    ) -> Result<Option<String>, String> {
        let path = Draft::spec_path(folder);
        let Some((text, spec)) = draft
            .read(&path)
            .and_then(|text| Self::without(&text, folder, lines))
        else {
            return Ok(Some("the spec does not parse without them".to_string()));
        };
        let after = self.findings(draft, std::slice::from_ref(&spec))?;
        if let Some(first) = Self::new_findings(findings, &after).first() {
            return Ok(Some(format!(
                "`connor check` fails without them: [{}] {}",
                first.code, first.message
            )));
        }
        if after.len() >= findings.len() {
            return Ok(Some("it repairs no finding".to_string()));
        }
        *findings = after;
        Self::write(self.root, draft, folder, text, &spec)?;
        Ok(None)
    }

    /// `text` without one block line per entry of `lines`.
    fn without(text: &str, folder: &str, lines: &[String]) -> Option<(String, Spec)> {
        let block = SpecMarkdown::block(text).ok()?;
        let mut left: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut out = String::new();
        for (index, raw) in text.split_inclusive('\n').enumerate() {
            let inside = block.fence_line < index + 1 && index + 1 < block.close_line;
            if let Some(i) = left.iter().position(|l| inside && *l == raw.trim()) {
                left.remove(i);
                continue;
            }
            out.push_str(raw);
        }
        if !left.is_empty() {
            return None;
        }
        let spec = SpecParser::parse(&out, folder).ok()?;
        Some((out, spec))
    }

    /// Writes a spec text with its generated sections brought up to date.
    fn write(
        root: &Path,
        draft: &mut Draft,
        folder: &str,
        text: String,
        spec: &Spec,
    ) -> Result<(), String> {
        let generated = SectionHelpers::generated(root, spec);
        let text = SectionHelpers::refresh(&text, &generated).unwrap_or(text);
        draft.write(&Draft::spec_path(folder), &text)?;
        Ok(())
    }

    /// Writes the set's lines (and the generated sections that follow from them).
    fn commit(
        root: &Path,
        draft: &mut Draft,
        set: &LineSet,
        outcome: &mut GateOutcome,
    ) -> Result<(), String> {
        let Some((text, spec)) = Self::edited(draft, set) else {
            return Ok(());
        };
        Self::write(root, draft, &set.folder, text, &spec)?;
        outcome.kept.extend(
            set.lines
                .iter()
                .map(|line| format!("{}: {line}", set.folder)),
        );
        Ok(())
    }

    /// The spec text and spec with the set's lines at the end of the block.
    fn edited(draft: &Draft, set: &LineSet) -> Option<(String, Spec)> {
        let text = draft.read(&Draft::spec_path(&set.folder))?;
        let text = SpecEditor::append(&text, &set.folder, &set.lines)?;
        let spec = SpecParser::parse(&text, &set.folder).ok()?;
        Some((text, spec))
    }

    fn key(d: &Diagnostic) -> Key {
        (
            d.code,
            d.file.clone(),
            d.message.clone(),
            d.component.clone(),
            d.target.clone(),
        )
    }
}
