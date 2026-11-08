//! `/review` (#263 P2): the model reviews a thread's changes.
//!
//! Flow: [`ReviewHelpers::target`] picks what to diff (the thread's worktree against its
//! base commit, or the thread's checkout against a git rev), [`ReviewHelpers::gather`]
//! collects the capped diff, runs `connor check` (all stages) and keeps the findings and
//! `.connor.md` intent of the components the diff touches, and [`ReviewHelpers::ask`]
//! asks the thread's model for structured findings. [`ReviewHelpers::report`] adds the
//! `[context]` note that "Send to agent" puts on the thread's next message.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::{ThreadWorktree, WorktreeHelpers};
use crate::check::{CheckHelpers, CheckMode, Diagnostic};
use crate::llm::{JsonAskInput, ModelClient, StructuredHelpers};
use crate::scip::ScipIndex;

/// Diff text sent to the model, at most.
const MAX_REVIEW_DIFF_BYTES: usize = 60_000;
/// One file's diff larger than this is skipped (listed, not sent).
const MAX_REVIEW_FILE_BYTES: usize = 20_000;
/// Findings kept from one reply.
const MAX_FINDINGS: usize = 50;
const REVIEW_MAX_TOKENS: u32 = 8_000;

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("{reason}")]
    Target { reason: String },
    #[error("cannot read the changes: {reason}")]
    Diff { reason: String },
    #[error("nothing to review: no changes against {base}")]
    NoChanges { base: String },
    #[error("connor check failed: {reason}")]
    Check { reason: String },
    #[error("the model review failed: {reason}")]
    Model { reason: String },
}

/// What to diff: a checkout folder and the commit it is compared to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewTarget {
    /// The checkout (thread worktree or main tree).
    pub dir: PathBuf,
    /// Full commit id.
    pub base: String,
    /// For people: `branch connor/x vs 1a2b3c4`.
    pub label: String,
}

/// Input for [`ReviewHelpers::target`].
pub struct TargetInput<'a> {
    /// The thread's checkout (its worktree, or the main tree).
    pub thread_root: &'a Path,
    pub worktree: Option<&'a ThreadWorktree>,
    /// A git rev the user gave (`/review <base>`).
    pub base: Option<&'a str>,
}

/// One file of the diff that was not sent to the model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedFile {
    pub path: String,
    pub bytes: usize,
    pub reason: String,
}

/// A touched component's intent: its `.connor.md` ```` ```connor ```` block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentIntent {
    pub component: String,
    /// The block body; empty when the component has no readable `.connor.md`.
    pub spec: String,
}

/// Everything the model gets.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewMaterial {
    pub label: String,
    pub base: String,
    /// Every changed file.
    pub files: Vec<String>,
    /// The diff text sent (whole files only).
    pub diff: String,
    pub skipped: Vec<SkippedFile>,
    /// Components the changed files are in.
    pub components: Vec<String>,
    /// `connor check` findings about those components.
    pub check: Vec<Diagnostic>,
    pub intents: Vec<ComponentIntent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    High,
    Medium,
    Low,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    /// Any other text is `medium`.
    fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "high" | "critical" | "major" => Self::High,
            "low" | "minor" | "info" => Self::Low,
            _ => Self::Medium,
        }
    }
}

/// One review finding from the model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFinding {
    /// Repo-relative path.
    pub file: String,
    /// 1-based line in the new file, when the model named one.
    pub line: Option<usize>,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub suggestion: Option<String>,
}

/// `POST /api/agent/threads/{id}/review` and `/review` in the TUI.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReport {
    pub label: String,
    pub base: String,
    pub files: Vec<String>,
    pub skipped: Vec<SkippedFile>,
    pub components: Vec<String>,
    pub check: Vec<Diagnostic>,
    /// Most severe first.
    pub findings: Vec<ReviewFinding>,
    /// The `[context]` note text for "Send to agent".
    pub context_note: String,
}

/// Input for [`ReviewHelpers::ask`].
pub struct AskReviewInput<'a> {
    pub client: &'a ModelClient,
    pub model: &'a str,
    pub material: &'a ReviewMaterial,
}

/// One file's part of a unified diff.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FilePatch {
    path: String,
    text: String,
}

pub struct ReviewHelpers;

impl ReviewHelpers {
    /// The worktree against its base commit, or the checkout against `base` when given.
    pub fn target(input: TargetInput<'_>) -> Result<ReviewTarget, ReviewError> {
        let TargetInput {
            thread_root,
            worktree,
            base,
        } = input;
        match (base.map(str::trim).filter(|b| !b.is_empty()), worktree) {
            (Some(rev), _) => {
                let commit = WorktreeHelpers::resolve_commit(thread_root, rev).map_err(|_| {
                    ReviewError::Target {
                        reason: format!("`{rev}` is not a commit in this repo"),
                    }
                })?;
                let at = worktree.map_or("the working tree".to_string(), |w| {
                    format!("branch {}", w.branch)
                });
                Ok(ReviewTarget {
                    dir: thread_root.to_path_buf(),
                    label: format!("{at} vs {rev} ({})", Self::short(&commit)),
                    base: commit,
                })
            }
            (None, Some(worktree)) => Ok(ReviewTarget {
                dir: thread_root.to_path_buf(),
                base: worktree.base.clone(),
                label: format!(
                    "branch {} vs its base {}",
                    worktree.branch,
                    Self::short(&worktree.base)
                ),
            }),
            (None, None) => Err(ReviewError::Target {
                reason: "this thread works in the main tree (no worktree); name a base: `/review <rev>` (for example `/review HEAD` or `/review master`)".to_string(),
            }),
        }
    }

    /// Blocking: the capped diff, `connor check` (all stages) of the checkout, and the
    /// findings and intent of the touched components.
    pub fn gather(target: &ReviewTarget, scip: &ScipIndex) -> Result<ReviewMaterial, ReviewError> {
        let (files, diff) =
            WorktreeHelpers::diff_against(&target.dir, &target.base).map_err(|err| {
                ReviewError::Diff {
                    reason: err.to_string(),
                }
            })?;
        if files.is_empty() {
            return Err(ReviewError::NoChanges {
                base: target.label.clone(),
            });
        }
        let report = CheckHelpers::run(&target.dir, scip, CheckMode::AllStages).map_err(|err| {
            ReviewError::Check {
                reason: err.to_string(),
            }
        })?;
        let touched = CheckHelpers::touched_findings(report, &files);
        Ok(Self::material(MaterialInput {
            target,
            files,
            diff: &diff,
            components: touched.components,
            check: touched.diagnostics,
        }))
    }

    /// Asks the model for findings (one JSON object, one repair retry).
    pub async fn ask(input: AskReviewInput<'_>) -> Result<Vec<ReviewFinding>, ReviewError> {
        let AskReviewInput {
            client,
            model,
            material,
        } = input;
        let value = StructuredHelpers::ask_json(&JsonAskInput {
            client,
            model,
            system: REVIEW_SYSTEM,
            user: &Self::prompt(material),
            schema: &Self::schema(),
            max_tokens: REVIEW_MAX_TOKENS,
        })
        .await
        .map_err(|err| ReviewError::Model {
            reason: err.to_string(),
        })?;
        Ok(Self::parse_findings(&value, &material.files))
    }

    /// The report for the surfaces, with the "Send to agent" note.
    pub fn report(material: ReviewMaterial, findings: Vec<ReviewFinding>) -> ReviewReport {
        let ReviewMaterial {
            label,
            base,
            files,
            diff: _,
            skipped,
            components,
            check,
            intents: _,
        } = material;
        let mut report = ReviewReport {
            label,
            base,
            files,
            skipped,
            components,
            check,
            findings,
            context_note: String::new(),
        };
        report.context_note = Self::context_note(&report);
        report
    }

    /// The model's `findings`, cleaned: a finding needs a file and a title; unknown
    /// severities are `medium`; most severe first, then by file and line. `files` are
    /// the changed files, used to undo a diff-style `b/` prefix.
    fn parse_findings(value: &Value, files: &[String]) -> Vec<ReviewFinding> {
        let text = |item: &Value, key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let mut findings: Vec<ReviewFinding> = value
            .get("findings")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|item| {
                Some(ReviewFinding {
                    file: Self::finding_path(&text(item, "file")?, files),
                    line: Self::line(item.get("line")),
                    severity: Severity::parse(&text(item, "severity").unwrap_or_default()),
                    title: text(item, "title")?,
                    detail: text(item, "detail").unwrap_or_default(),
                    suggestion: text(item, "suggestion"),
                })
            })
            .take(MAX_FINDINGS)
            .collect();
        findings.sort_by(|a, b| (a.severity, &a.file, a.line).cmp(&(b.severity, &b.file, b.line)));
        findings
    }

    /// A finding's path as repo-relative: without `./`, and without the `b/` of a diff
    /// header only when that names a changed file (a real `b/` folder keeps it).
    fn finding_path(raw: &str, files: &[String]) -> String {
        let path = raw.trim_start_matches("./");
        let changed = |p: &str| files.iter().any(|f| f == p);
        match path.strip_prefix("b/") {
            Some(rest) if !changed(path) && changed(rest) => rest.to_string(),
            _ => path.to_string(),
        }
    }

    /// The `[context]` note: the findings and check findings, so the next message can
    /// say "fix these".
    fn context_note(report: &ReviewReport) -> String {
        let mut note = format!(
            "Review of {} ({} finding(s), {} connor check finding(s)):",
            report.label,
            report.findings.len(),
            report.check.len()
        );
        for (at, f) in report.findings.iter().enumerate() {
            let place = f
                .line
                .map_or_else(|| f.file.clone(), |line| format!("{}:{line}", f.file));
            note.push_str(&format!(
                "\n{}. [{}] {place} — {}",
                at + 1,
                f.severity.as_str(),
                f.title
            ));
            if !f.detail.is_empty() {
                note.push_str(&format!("\n   {}", f.detail));
            }
            if let Some(suggestion) = &f.suggestion {
                note.push_str(&format!("\n   Suggestion: {suggestion}"));
            }
        }
        for d in &report.check {
            let place = d
                .line
                .map_or_else(|| d.file.clone(), |line| format!("{}:{line}", d.file));
            note.push_str(&format!(
                "\n- connor check {:?} {place}: {}",
                d.code, d.message
            ));
        }
        if !report.skipped.is_empty() {
            let names: Vec<&str> = report.skipped.iter().map(|s| s.path.as_str()).collect();
            note.push_str(&format!("\nNot reviewed (too large): {}", names.join(", ")));
        }
        note
    }

    /// The JSON schema of the reply.
    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "findings": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "file": { "type": "string" },
                            "line": { "type": "integer" },
                            "severity": { "type": "string", "enum": ["high", "medium", "low"] },
                            "title": { "type": "string" },
                            "detail": { "type": "string" },
                            "suggestion": { "type": "string" }
                        },
                        "required": ["file", "severity", "title", "detail"]
                    }
                }
            },
            "required": ["findings"]
        })
    }

    /// The user message: intent, check findings, skipped files, then the diff.
    fn prompt(material: &ReviewMaterial) -> String {
        let mut text = format!(
            "Review these changes: {}.\nChanged files: {}\n",
            material.label,
            material.files.join(", ")
        );
        text.push_str("\nIntent of the touched components (`.connor.md` connor blocks):\n");
        for intent in &material.intents {
            let spec = if intent.spec.is_empty() {
                "(no .connor.md spec)"
            } else {
                intent.spec.as_str()
            };
            text.push_str(&format!("\n## {}\n{spec}\n", intent.component));
        }
        if material.check.is_empty() {
            text.push_str("\n`connor check` (all stages): no findings for these components.\n");
        } else {
            text.push_str("\n`connor check` (all stages) findings for these components:\n");
            for d in &material.check {
                let place = d
                    .line
                    .map_or_else(|| d.file.clone(), |line| format!("{}:{line}", d.file));
                text.push_str(&format!("- {:?} {place}: {}\n", d.code, d.message));
            }
        }
        if !material.skipped.is_empty() {
            text.push_str("\nNot included (too large; do not guess their content):\n");
            for s in &material.skipped {
                text.push_str(&format!("- {} ({} bytes)\n", s.path, s.bytes));
            }
        }
        text.push_str("\nUnified diff:\n");
        text.push_str(&material.diff);
        text
    }

    fn material(input: MaterialInput<'_>) -> ReviewMaterial {
        let MaterialInput {
            target,
            files,
            diff,
            components,
            check,
        } = input;
        let (diff, skipped) = Self::cap(Self::split_patches(diff));
        let intents = components
            .iter()
            .map(|component| ComponentIntent {
                component: component.clone(),
                spec: Self::intent(&target.dir, component),
            })
            .collect();
        ReviewMaterial {
            label: target.label.clone(),
            base: target.base.clone(),
            files,
            diff,
            skipped,
            components,
            check,
            intents,
        }
    }

    /// Splits a unified diff at each `diff --git` header.
    fn split_patches(diff: &str) -> Vec<FilePatch> {
        let mut patches: Vec<FilePatch> = Vec::new();
        for line in diff.split_inclusive('\n') {
            if let Some(header) = line.strip_prefix("diff --git ") {
                patches.push(FilePatch {
                    path: Self::patch_path(header),
                    text: String::new(),
                });
            }
            match patches.last_mut() {
                Some(patch) => patch.text.push_str(line),
                None => patches.push(FilePatch {
                    path: String::new(),
                    text: line.to_string(),
                }),
            }
        }
        patches
    }

    /// `a/x b/y` → `y` (the new path).
    fn patch_path(header: &str) -> String {
        let header = header.trim_end();
        header
            .rsplit_once(" b/")
            .map_or(header, |(_, path)| path)
            .to_string()
    }

    /// Whole patches up to the size limits; the rest are listed as skipped.
    fn cap(patches: Vec<FilePatch>) -> (String, Vec<SkippedFile>) {
        let mut sent = String::new();
        let mut skipped = Vec::new();
        for patch in patches {
            let bytes = patch.text.len();
            let reason = if bytes > MAX_REVIEW_FILE_BYTES {
                Some(format!(
                    "the file's diff is over {MAX_REVIEW_FILE_BYTES} bytes"
                ))
            } else if sent.len() + bytes > MAX_REVIEW_DIFF_BYTES {
                Some(format!(
                    "the review diff reached {MAX_REVIEW_DIFF_BYTES} bytes"
                ))
            } else {
                None
            };
            match reason {
                Some(reason) => skipped.push(SkippedFile {
                    path: patch.path,
                    bytes,
                    reason,
                }),
                None => sent.push_str(&patch.text),
            }
        }
        (sent, skipped)
    }

    /// The component's ```` ```connor ```` block body, or empty.
    fn intent(dir: &Path, component: &str) -> String {
        let file = if component == "." {
            dir.join(".connor.md")
        } else {
            dir.join(component).join(".connor.md")
        };
        std::fs::read_to_string(file)
            .map(|text| Self::spec_block(&text))
            .unwrap_or_default()
    }

    /// The lines between the ```` ```connor ```` fence and its closing fence.
    fn spec_block(text: &str) -> String {
        text.lines()
            .skip_while(|line| line.trim_end() != "```connor")
            .skip(1)
            .take_while(|line| !line.starts_with("```"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn line(value: Option<&Value>) -> Option<usize> {
        match value? {
            Value::Number(n) => n.as_u64().map(|n| n as usize),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        }
        .filter(|line| *line > 0)
    }

    fn short(commit: &str) -> &str {
        commit.get(..7).unwrap_or(commit)
    }
}

/// Input for [`ReviewHelpers::material`].
struct MaterialInput<'a> {
    target: &'a ReviewTarget,
    files: Vec<String>,
    diff: &'a str,
    components: Vec<String>,
    check: Vec<Diagnostic>,
}

const REVIEW_SYSTEM: &str = "You review a code change in a repo that Connor splits into components. Each component has a `.connor.md` spec whose connor block states its intent: `uses` (allowed dependencies), `never` (forbidden ones), `allow` (accepted exceptions) and `flow` (call paths that must stay true). Find real problems in the diff: bugs, wrong logic, missing error handling, security issues, and scope or architecture violations against the specs and the `connor check` findings. Be specific: name the file and the line in the new file, say what is wrong and why, and give a concrete fix. No style nits, unless the style hides a bug. Report nothing you cannot see in the diff. An empty list is a valid answer.";

#[cfg(test)]
mod tests;
