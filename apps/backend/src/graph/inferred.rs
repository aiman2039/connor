//! Model-proposed edges ("meaning layer"): links the code index cannot see (trait
//! objects, closures, queues, HTTP). Every proposal must cite `file:line` evidence inside
//! the source component and point at a real component. Valid proposals are stored in the
//! source component's `.connor.jsonc` as unapproved (`approved: false`); a human approves or
//! rejects each one.

use std::collections::BTreeSet;
use std::path::Path;

use crate::error::BackendError;
use crate::scope::{InferredEdgeMeta, META_FILE, SaveConnorMetaInput, ScopeHelpers};

pub struct InferredHelpers;

impl InferredHelpers {
    /// Exact problems with one proposal from `from` (empty = valid). The messages are
    /// written so a model can fix the proposal.
    pub fn validate(
        workspace_root: &Path,
        components: &BTreeSet<String>,
        from: &str,
        edge: &InferredEdgeMeta,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let to = ScopeHelpers::normalize_rel_folder(&edge.to);
        if to == from {
            errors.push(format!("`to` `{to}` is the source component itself"));
        } else if !components.contains(&to) {
            errors.push(format!(
                "`to` `{to}` is not a component; use one of: {}",
                components.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        if edge.label.trim().is_empty() {
            errors.push("`label` is empty; say what crosses the edge".to_string());
        }
        match edge
            .evidence
            .rsplit_once(':')
            .map(|(f, l)| (f.trim(), l.trim().parse::<usize>()))
        {
            Some((file, Ok(line))) if line > 0 => {
                if !(from == "." || file.starts_with(&format!("{from}/"))) {
                    errors.push(format!(
                        "evidence `{file}` must be a file inside the source component `{from}`"
                    ));
                } else if file.split('/').any(|s| s == "..") {
                    errors.push(format!("evidence `{file}` must not contain `..`"));
                } else {
                    match std::fs::read_to_string(workspace_root.join(file)) {
                        Err(_) => errors.push(format!("evidence file `{file}` does not exist")),
                        Ok(text) => {
                            let lines = text.lines().count();
                            if line > lines {
                                errors.push(format!("evidence line {line} is past the end of `{file}` ({lines} lines)"));
                            }
                        }
                    }
                }
            }
            _ => errors.push(format!(
                "evidence `{}` must be `path/to/file:line`",
                edge.evidence
            )),
        }
        errors
    }

    /// Adds valid proposals to `from`'s `.connor.jsonc` as unapproved (skips ones already there
    /// by target and evidence). Returns how many were added.
    pub fn store(
        workspace_root: &Path,
        from: &str,
        proposals: &[InferredEdgeMeta],
    ) -> Result<usize, BackendError> {
        let mut meta = ScopeHelpers::read_connor_meta(workspace_root, from)?.unwrap_or_default();
        let mut added = 0;
        for p in proposals {
            let p = InferredEdgeMeta {
                to: ScopeHelpers::normalize_rel_folder(&p.to),
                approved: false,
                ..p.clone()
            };
            if !meta
                .inferred_edges
                .iter()
                .any(|e| e.to == p.to && e.evidence == p.evidence)
            {
                meta.inferred_edges.push(p);
                added += 1;
            }
        }
        if added > 0 {
            ScopeHelpers::save_connor_meta(&SaveConnorMetaInput {
                workspace_root,
                folder: from,
                meta: &meta,
            })?;
        }
        Ok(added)
    }

    /// Approves (keeps, `approved: true`) or rejects (removes) the edge from `from` to
    /// `to` with this evidence. Returns the decided edge.
    pub fn decide(
        workspace_root: &Path,
        from: &str,
        to: &str,
        evidence: &str,
        approve: bool,
    ) -> Result<InferredEdgeMeta, BackendError> {
        let mut meta = ScopeHelpers::read_connor_meta(workspace_root, from)?.ok_or_else(|| {
            BackendError::NotFound {
                item: format!("`{from}/{META_FILE}`"),
            }
        })?;
        let to = ScopeHelpers::normalize_rel_folder(to);
        let index = meta
            .inferred_edges
            .iter()
            .position(|e| e.to == to && e.evidence == evidence)
            .ok_or_else(|| BackendError::NotFound {
                item: format!("proposed edge `{from}` → `{to}` ({evidence})"),
            })?;
        let edge = if approve {
            meta.inferred_edges[index].approved = true;
            meta.inferred_edges[index].clone()
        } else {
            meta.inferred_edges.remove(index)
        };
        ScopeHelpers::save_connor_meta(&SaveConnorMetaInput {
            workspace_root,
            folder: from,
            meta: &meta,
        })?;
        Ok(edge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "connor-inferred-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/src")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(
            dir.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"oneLiner\": \"a\" }",
        )
        .unwrap();
        std::fs::write(dir.join("a/src/q.rs"), "line1\nline2\nline3\n").unwrap();
        dir
    }

    fn edge(to: &str, evidence: &str) -> InferredEdgeMeta {
        InferredEdgeMeta {
            to: to.to_string(),
            label: "queue: jobs".to_string(),
            data_type: None,
            evidence: evidence.to_string(),
            approved: true,
        }
    }

    #[test]
    fn validator_returns_exact_fixable_errors() {
        let dir = repo();
        let components: BTreeSet<String> = ["a", "b"].map(str::to_string).into();
        let check = |e: InferredEdgeMeta| InferredHelpers::validate(&dir, &components, "a", &e);
        assert!(check(edge("b", "a/src/q.rs:2")).is_empty());
        assert_eq!(
            check(edge("a", "a/src/q.rs:2")),
            ["`to` `a` is the source component itself"]
        );
        assert!(
            check(edge("c", "a/src/q.rs:2"))[0]
                .starts_with("`to` `c` is not a component; use one of: a, b")
        );
        assert_eq!(
            check(edge("b", "a/src/q.rs:9")),
            ["evidence line 9 is past the end of `a/src/q.rs` (3 lines)"]
        );
        assert_eq!(
            check(edge("b", "b/x.rs:1")),
            ["evidence `b/x.rs` must be a file inside the source component `a`"]
        );
        assert_eq!(
            check(edge("b", "a/src/none.rs:1")),
            ["evidence file `a/src/none.rs` does not exist"]
        );
        assert_eq!(
            check(edge("b", "somewhere")),
            ["evidence `somewhere` must be `path/to/file:line`"]
        );
    }

    #[test]
    fn store_as_unapproved_then_approve_or_reject() {
        let dir = repo();
        let added = InferredHelpers::store(
            &dir,
            "a",
            &[edge("b", "a/src/q.rs:2"), edge("b", "a/src/q.rs:2")],
        )
        .unwrap();
        assert_eq!(added, 1);
        let meta = ScopeHelpers::read_connor_meta(&dir, "a").unwrap().unwrap();
        assert!(!meta.inferred_edges[0].approved, "stored for review");
        InferredHelpers::decide(&dir, "a", "b", "a/src/q.rs:2", true).unwrap();
        assert!(
            ScopeHelpers::read_connor_meta(&dir, "a")
                .unwrap()
                .unwrap()
                .inferred_edges[0]
                .approved
        );
        InferredHelpers::decide(&dir, "a", "b", "a/src/q.rs:2", false).unwrap();
        assert!(
            ScopeHelpers::read_connor_meta(&dir, "a")
                .unwrap()
                .unwrap()
                .inferred_edges
                .is_empty()
        );
        assert!(InferredHelpers::decide(&dir, "a", "b", "a/src/q.rs:2", true).is_err());
    }
}
