//! Rule edits from the chart as reviewed diffs (#520). `POST /api/spec/propose` gives the
//! unified diff of one `.connor.md`, what the edit tightens and weakens, and a preview of
//! the check with the edit applied (in memory). `POST /api/spec/apply` writes it, only
//! when the file is still the one the user reviewed. Nothing is written without the second
//! call. Only the ```` ```connor ```` block of `.connor.md` changes; `.connor.jsonc` (and
//! its approval fields) never does.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, SharedState};
use crate::check::{CheckHelpers, CheckMode, CheckOptions, CheckReport, EvidenceMode};
use crate::error::BackendError;
use crate::explore::ExplorerHelpers;
use crate::scope::ScopeHelpers;
use crate::spec::{SPEC_FILE, SpecDate, SpecDiff, SpecEdit, SpecParser};

/// `POST /api/spec/propose` and `POST /api/spec/apply`.
#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
pub struct SpecEditBody {
    /// The component folder whose `.connor.md` changes.
    pub component: String,
    pub edits: Vec<SpecEdit>,
    /// Apply only: the `base` of the reviewed proposal (the file's SHA-256 then).
    #[serde(default)]
    pub base: Option<String>,
}

/// A finding the edit adds or removes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PreviewFinding {
    pub code: String,
    pub component: Option<String>,
    pub target: Option<String>,
    pub message: String,
}

/// The check before and after the edit.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SpecPreview {
    /// Findings now.
    pub before: usize,
    /// Findings with the edit applied.
    pub after: usize,
    pub added: Vec<PreviewFinding>,
    pub removed: Vec<PreviewFinding>,
}

/// `POST /api/spec/propose`: the reviewed diff. Nothing is written.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SpecProposal {
    pub component: String,
    /// Repo-relative `.connor.md`.
    pub file: String,
    /// SHA-256 of the file now; `apply` refuses when the file changed since.
    pub base: String,
    /// Unified diff of the file.
    pub diff: String,
    /// The rules the edit makes stricter and looser, in words (`SpecDiff`).
    pub tightens: Vec<String>,
    pub weakens: Vec<String>,
    pub preview: SpecPreview,
}

/// `POST /api/spec/apply`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SpecApplied {
    pub file: String,
    /// SHA-256 of the written file.
    pub sha: String,
}

/// The edited spec of one component.
struct Edited {
    folder: String,
    file: String,
    base: String,
    before: String,
    after: String,
}

impl RouteHelpers {
    pub(super) async fn propose_spec(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<SpecEditBody>,
    ) -> Result<Json<SpecProposal>, BackendError> {
        let edited = Self::edited_spec(&state, &body, None)?;
        let old = SpecParser::parse(&edited.before, &edited.folder).ok();
        let new = SpecParser::parse(&edited.after, &edited.folder).map_err(|_| {
            BackendError::BadRequest {
                reason: "the edited spec does not parse".to_string(),
            }
        })?;
        let worker = Arc::clone(&state);
        let proposed = new.clone();
        let (now, then) = tokio::task::spawn_blocking(move || {
            let options = CheckOptions {
                mode: CheckMode::AllStages,
                today: SpecDate::today(),
                evidence: EvidenceMode::Cached,
            };
            let now = CheckHelpers::run_with(&worker.workspace_root, &worker.scip, &options)?;
            // The same check, reading the edited spec from memory.
            let then = CheckHelpers::run_preview(
                &worker.workspace_root,
                &worker.scip,
                &options,
                Some(&proposed),
            )?;
            Ok::<_, BackendError>((now, then))
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: format!("check task failed: {err}"),
        })??;
        let diff = SpecDiff::between(old.as_ref(), &new);
        Ok(Json(SpecProposal {
            diff: similar::TextDiff::from_lines(&edited.before, &edited.after)
                .unified_diff()
                .context_radius(3)
                .header(&format!("a/{}", edited.file), &format!("b/{}", edited.file))
                .to_string(),
            component: edited.folder,
            file: edited.file,
            base: edited.base,
            tightens: diff.tightens,
            weakens: diff.weakens,
            preview: Self::spec_preview(&now, &then),
        }))
    }

    pub(super) async fn apply_spec(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<SpecEditBody>,
    ) -> Result<Json<SpecApplied>, BackendError> {
        let Some(base) = body.base.as_deref() else {
            return Err(BackendError::BadRequest {
                reason: "`base` is required: propose the edit first".to_string(),
            });
        };
        let edited = Self::edited_spec(&state, &body, Some(base))?;
        let sha = ExplorerHelpers::save(&state.workspace_root, &edited.file, &edited.after, base)?;
        Ok(Json(SpecApplied {
            file: edited.file,
            sha,
        }))
    }

    /// The component's `.connor.md` now and with every edit applied in order. With
    /// `expected`, a file whose SHA-256 differs is a conflict (it changed since review).
    fn edited_spec(
        state: &SharedState,
        body: &SpecEditBody,
        expected: Option<&str>,
    ) -> Result<Edited, BackendError> {
        let folder = ScopeHelpers::normalize_rel_folder(&body.component);
        if body.edits.is_empty() {
            return Err(BackendError::BadRequest {
                reason: "no edits".to_string(),
            });
        }
        let file = if folder == "." {
            SPEC_FILE.to_string()
        } else {
            format!("{folder}/{SPEC_FILE}")
        };
        let path = state.workspace_root.join(&file);
        let before = std::fs::read_to_string(&path).map_err(|_| BackendError::BadRequest {
            reason: format!("`{folder}` has no {SPEC_FILE}"),
        })?;
        let base = ScopeHelpers::sha256_hex(&before);
        if expected.is_some_and(|sha| sha != base) {
            return Err(BackendError::Conflict {
                reason: format!("`{file}` changed since the proposal; propose again"),
            });
        }
        let mut after = before.clone();
        for (n, edit) in body.edits.iter().enumerate() {
            after = edit
                .apply(&after, &folder)
                .ok_or_else(|| BackendError::BadRequest {
                    reason: format!(
                        "edit {} does not apply to `{file}`: the rule is already there, the entry is missing, or the result does not parse",
                        n + 1
                    ),
                })?;
        }
        Ok(Edited {
            folder,
            file,
            base,
            before,
            after,
        })
    }

    /// The findings the edit adds and removes, and the counts before and after.
    fn spec_preview(now: &CheckReport, then: &CheckReport) -> SpecPreview {
        let count = |report: &CheckReport| {
            let mut out = BTreeMap::<PreviewFinding, usize>::new();
            for d in &report.diagnostics {
                let key = PreviewFinding {
                    code: d.code.to_string(),
                    component: d.component.clone(),
                    target: d.target.clone(),
                    message: d.message.clone(),
                };
                *out.entry(key).or_default() += 1;
            }
            out
        };
        let (old, new) = (count(now), count(then));
        let more = |a: &BTreeMap<PreviewFinding, usize>, b: &BTreeMap<PreviewFinding, usize>| {
            a.iter()
                .flat_map(|(k, n)| {
                    std::iter::repeat_n(k.clone(), n.saturating_sub(b.get(k).copied().unwrap_or(0)))
                })
                .collect::<Vec<_>>()
        };
        SpecPreview {
            before: now.diagnostics.len(),
            after: then.diagnostics.len(),
            added: more(&new, &old),
            removed: more(&old, &new),
        }
    }
}

#[cfg(test)]
mod tests;
