//! `connor check --fix`: mechanical fixes for `connor check` findings. It never decides
//! intent for the user:
//!
//! - C0005 (unused `uses` entry): removes the entry from `.connor.md`.
//! - C0007 (unused `allow`): removes the `allow` line from `.connor.md`.
//! - C0001 (manifest, no `.connor.jsonc`): creates draft `.connor.jsonc` / `.connor.md`
//!   with the `connor init` code path.
//! - C0004 (undeclared dependency): adds the target to `uses`, only when asked
//!   (`--fix-uses`), because that changes intent. Never adds a `never` folder.
//! - C0026 (`oneLiner` differs from the spec `purpose`): removes `oneLiner` from
//!   `.connor.jsonc`; the `purpose` is the source.
//!
//! Every other finding needs a human. Spec edits keep comments, blank lines and order;
//! a `.connor.md` that does not parse is never edited.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use serde::Serialize;

use crate::check::{CheckReport, Code, Diagnostic};
use crate::error::BackendError;
use crate::init::InitHelpers;
use crate::scip::ScipIndex;
use crate::scope::{META_FILE, ScopeHelpers};
use crate::spec::{SPEC_FILE, SpecEditor};

/// One fixed finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fixed {
    pub code: Code,
    /// Repo-relative path of the changed (or created) file.
    pub file: String,
    /// What changed, e.g. "removed `b` from `uses`".
    pub change: String,
}

/// One file to write: an edit (`before` is the current text) or a new file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Repo-relative path.
    pub path: String,
    /// `None` for a new file.
    pub before: Option<String>,
    pub after: String,
}

/// The fixes for one check report. Nothing is written until [`FixHelpers::write`].
#[derive(Clone, Debug, Default)]
pub struct FixPlan {
    pub fixed: Vec<Fixed>,
    /// Sorted by path.
    pub changes: Vec<FileChange>,
    /// The findings the changes resolve.
    pub resolved: Vec<Diagnostic>,
    /// Follow-up work for a human, e.g. a placeholder `oneLiner` to replace.
    pub todo: Vec<String>,
}

/// What [`FixHelpers::plan`] may change.
#[derive(Clone, Copy, Debug)]
pub struct FixOptions {
    /// Add undeclared dependencies (C0004) to `uses`. This changes intent.
    pub add_uses: bool,
}

/// One edit of a `.connor.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SpecOp {
    RemoveUses(String),
    RemoveAllow { code: String, target: String },
    AddUses(String),
}

pub struct FixHelpers;

impl FixHelpers {
    /// Blocking: plans the fixes for `report`, which must come from
    /// [`crate::check::CheckMode::AllStages`]. Runs the indexers only for C0001 fixes
    /// (the new `uses` come from the real dependencies, as in `connor init`).
    pub fn plan(
        workspace_root: &Path,
        scip: &ScipIndex,
        report: &CheckReport,
        options: FixOptions,
    ) -> Result<FixPlan, BackendError> {
        let FixOptions { add_uses } = options;
        let mut plan = FixPlan::default();
        for (folder, ops) in Self::spec_ops(workspace_root, report, add_uses)? {
            Self::plan_spec(workspace_root, &folder, &ops, &mut plan)?;
        }
        Self::plan_one_liners(workspace_root, report, &mut plan)?;
        Self::plan_new_components(workspace_root, scip, report, &mut plan)?;
        plan.changes.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(plan)
    }

    /// Writes every planned change. A new file is never written over an existing one.
    pub fn write(workspace_root: &Path, plan: &FixPlan) -> Result<(), BackendError> {
        for change in &plan.changes {
            let path = workspace_root.join(&change.path);
            let io = |source| BackendError::Io {
                path: path.display().to_string(),
                source,
            };
            if change.before.is_some() {
                std::fs::write(&path, &change.after).map_err(io)?;
            } else {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .and_then(|mut out| out.write_all(change.after.as_bytes()))
                    .map_err(io)?;
            }
        }
        Ok(())
    }

    /// A unified diff of every planned change (`a/` and `b/` paths, `/dev/null` for a
    /// new file).
    pub fn diff(plan: &FixPlan) -> String {
        plan.changes
            .iter()
            .map(|change| Self::file_diff(&change.path, change.before.as_deref(), &change.after))
            .collect()
    }

    /// A unified diff of one file (`before` `None`: a new file, `/dev/null`).
    pub fn file_diff(path: &str, before: Option<&str>, after: &str) -> String {
        let old = if before.is_some() {
            format!("a/{path}")
        } else {
            "/dev/null".to_string()
        };
        similar::TextDiff::from_lines(before.unwrap_or(""), after)
            .unified_diff()
            .header(&old, &format!("b/{path}"))
            .to_string()
    }

    /// The findings of `report` that `plan` does not resolve.
    pub fn unresolved(report: &CheckReport, plan: &FixPlan) -> Vec<Diagnostic> {
        report
            .diagnostics
            .iter()
            .filter(|d| !plan.resolved.contains(d))
            .cloned()
            .collect()
    }

    /// Spec edits per component folder, in finding order. Only components whose
    /// `.connor.md` parsed get edits.
    fn spec_ops(
        workspace_root: &Path,
        report: &CheckReport,
        add_uses: bool,
    ) -> Result<BTreeMap<String, Vec<(Diagnostic, SpecOp)>>, BackendError> {
        let mut ops: BTreeMap<String, Vec<(Diagnostic, SpecOp)>> = BTreeMap::new();
        for diagnostic in &report.diagnostics {
            let (Some(folder), true) = (
                diagnostic.component.as_deref(),
                matches!(diagnostic.code, Code::C0004 | Code::C0005 | Code::C0007),
            ) else {
                continue;
            };
            let has_spec = report
                .components
                .iter()
                .any(|c| c.folder == folder && c.spec.is_some());
            if !has_spec {
                continue;
            }
            let spec_file = Self::rel_file(folder, SPEC_FILE);
            let op = match (diagnostic.code, diagnostic.target.clone()) {
                (Code::C0004, Some(target)) if add_uses => Some(SpecOp::AddUses(target)),
                (Code::C0005, Some(target)) if diagnostic.file == spec_file => {
                    Some(SpecOp::RemoveUses(target))
                }
                (Code::C0007, _) if diagnostic.file == spec_file => {
                    let text = Self::read(workspace_root, &spec_file)?;
                    diagnostic
                        .line
                        .and_then(|line| SpecEditor::allow_at(&text, folder, line))
                        .map(|(code, target)| SpecOp::RemoveAllow { code, target })
                }
                _ => None,
            };
            if let Some(op) = op {
                ops.entry(folder.to_string())
                    .or_default()
                    .push((diagnostic.clone(), op));
            }
        }
        Ok(ops)
    }

    /// Applies `ops` to one component's `.connor.md`, one edit at a time.
    fn plan_spec(
        workspace_root: &Path,
        folder: &str,
        ops: &[(Diagnostic, SpecOp)],
        plan: &mut FixPlan,
    ) -> Result<(), BackendError> {
        let file = Self::rel_file(folder, SPEC_FILE);
        let before = Self::read(workspace_root, &file)?;
        let mut text = before.clone();
        let mut applied: Vec<&SpecOp> = Vec::new();
        for (diagnostic, op) in ops {
            if applied.contains(&op) {
                plan.resolved.push(diagnostic.clone());
                continue;
            }
            let Some(edited) = Self::apply(&text, folder, op) else {
                continue;
            };
            text = edited;
            applied.push(op);
            plan.resolved.push(diagnostic.clone());
            plan.fixed.push(Fixed {
                code: diagnostic.code,
                file: file.clone(),
                change: Self::describe(op),
            });
        }
        if text != before {
            plan.changes.push(FileChange {
                path: file,
                before: Some(before),
                after: text,
            });
        }
        Ok(())
    }

    fn apply(text: &str, folder: &str, op: &SpecOp) -> Option<String> {
        match op {
            SpecOp::RemoveUses(target) => SpecEditor::remove_uses(text, folder, target),
            SpecOp::RemoveAllow { code, target } => {
                SpecEditor::remove_allow(text, folder, code, target)
            }
            SpecOp::AddUses(target) => SpecEditor::add_uses(text, folder, target),
        }
    }

    fn describe(op: &SpecOp) -> String {
        match op {
            SpecOp::RemoveUses(target) => format!("removed `{target}` from `uses`"),
            SpecOp::RemoveAllow { code, target } => format!("removed `allow {code} {target}`"),
            SpecOp::AddUses(target) => format!("added `{target}` to `uses`"),
        }
    }

    /// C0026: removes `oneLiner` from `.connor.jsonc` (comments and layout kept).
    fn plan_one_liners(
        workspace_root: &Path,
        report: &CheckReport,
        plan: &mut FixPlan,
    ) -> Result<(), BackendError> {
        for diagnostic in report.diagnostics.iter().filter(|d| d.code == Code::C0026) {
            let before = Self::read(workspace_root, &diagnostic.file)?;
            let Ok(after) = ScopeHelpers::remove_meta_keys(&before, &["oneLiner"]) else {
                continue;
            };
            if after == before {
                continue;
            }
            plan.fixed.push(Fixed {
                code: Code::C0026,
                file: diagnostic.file.clone(),
                change: "removed `oneLiner` (the spec `purpose` is the source)".to_string(),
            });
            plan.resolved.push(diagnostic.clone());
            plan.changes.push(FileChange {
                path: diagnostic.file.clone(),
                before: Some(before),
                after,
            });
        }
        Ok(())
    }

    /// C0001: the draft `.connor.jsonc` / `.connor.md` that `connor init` plans for each
    /// reported folder. Other `connor init` files (a root component, `AGENTS.md`) are skipped.
    fn plan_new_components(
        workspace_root: &Path,
        scip: &ScipIndex,
        report: &CheckReport,
        plan: &mut FixPlan,
    ) -> Result<(), BackendError> {
        let uncovered: Vec<(&Diagnostic, &str)> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == Code::C0001)
            .filter_map(|d| Some((d, d.target.as_deref()?)))
            .collect();
        if uncovered.is_empty() {
            return Ok(());
        }
        let init = InitHelpers::plan(workspace_root, scip)?;
        for (diagnostic, folder) in uncovered {
            let owned = [
                Self::rel_file(folder, META_FILE),
                Self::rel_file(folder, SPEC_FILE),
            ];
            let files: Vec<_> = init
                .files
                .iter()
                .filter(|f| owned.contains(&f.path))
                .collect();
            if files.is_empty() {
                continue;
            }
            let names: Vec<String> = files.iter().map(|f| format!("`{}`", f.path)).collect();
            plan.fixed.push(Fixed {
                code: Code::C0001,
                file: owned[0].clone(),
                change: format!("created draft {}", names.join(", ")),
            });
            plan.resolved.push(diagnostic.clone());
            plan.todo.extend(
                init.placeholders
                    .iter()
                    .filter(|p| owned.contains(p))
                    .map(|p| format!("replace the placeholder `purpose` in `{p}`")),
            );
            plan.changes.extend(files.into_iter().map(|f| FileChange {
                path: f.path.clone(),
                before: None,
                after: f.content.clone(),
            }));
        }
        Ok(())
    }

    fn read(workspace_root: &Path, file: &str) -> Result<String, BackendError> {
        let path = workspace_root.join(file);
        std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })
    }

    fn rel_file(folder: &str, name: &str) -> String {
        if folder == "." {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        }
    }
}

#[cfg(test)]
mod tests;
