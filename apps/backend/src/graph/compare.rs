//! Compare the components graph at a base commit with the working tree.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::check::CheckHelpers;
use crate::error::BackendError;
use crate::spec::{SPEC_FILE, SpecParser};

/// The spec file name before `.connor.md` (plain DSL, no Markdown). Only [`CompareHelpers`]
/// reads it, and only in a base checkout: old commits still have this name.
const LEGACY_SPEC_FILE: &str = ".connor.spec";

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GraphDiff {
    pub base: String,
    pub base_commit: String,
    /// Component folders.
    pub added_nodes: Vec<String>,
    pub removed_nodes: Vec<String>,
    /// `[from, to]` declared dependencies (`uses` / `declaredDeps`).
    pub added_edges: Vec<[String; 2]>,
    pub removed_edges: Vec<[String; 2]>,
}

pub struct CompareHelpers;

impl CompareHelpers {
    /// Compares components (`.connor.jsonc` folders) and their declared dependencies at `base`
    /// (any git revision) with the working tree. Declared intent is precise and cheap to
    /// read from an old checkout; text-matched code edges would add false differences.
    pub fn compare(workspace_root: &Path, base: &str) -> Result<GraphDiff, BackendError> {
        if base.is_empty() || base.starts_with('-') || base.chars().any(char::is_whitespace) {
            return Err(BackendError::BadRequest {
                reason: format!("invalid revision `{base}`"),
            });
        }
        let git = |dir: &Path, args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .map_err(|err| BackendError::Provider {
                    reason: format!("cannot run git: {err}"),
                })
        };
        let sha = git(
            workspace_root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{base}^{{commit}}"),
            ],
        )?;
        if !sha.status.success() {
            return Err(BackendError::BadRequest {
                reason: format!("unknown revision `{base}`"),
            });
        }
        let sha = String::from_utf8_lossy(&sha.stdout).trim().to_string();
        let tmp = std::env::temp_dir().join(format!(
            "connor-compare-{}-{}",
            std::process::id(),
            &sha[..12.min(sha.len())]
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let tmp_str = tmp.display().to_string();
        let added = git(
            workspace_root,
            &["worktree", "add", "--detach", "--quiet", &tmp_str, &sha],
        )?;
        if !added.status.success() {
            return Err(BackendError::Provider {
                reason: format!(
                    "git worktree add failed: {}",
                    String::from_utf8_lossy(&added.stderr).trim()
                ),
            });
        }
        let before = CheckHelpers::declared(&tmp).map(|mut before| {
            Self::legacy_uses(&tmp, &mut before);
            before
        });
        let _ = git(workspace_root, &["worktree", "remove", "--force", &tmp_str]);
        let after = CheckHelpers::declared(workspace_root)?;
        Ok(Self::diff(base, &sha, &before?, &after))
    }

    /// Read-only fallback for a base commit from before `.connor.md`: a component with only
    /// a `.connor.spec` (plain DSL) gets its `uses` from that file. A file that does not
    /// parse is skipped. The working tree never takes this path.
    fn legacy_uses(root: &Path, declared: &mut [(String, Vec<String>)]) {
        for (folder, uses) in declared.iter_mut() {
            let dir = root.join(folder.as_str());
            if dir.join(SPEC_FILE).exists() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(dir.join(LEGACY_SPEC_FILE)) else {
                continue;
            };
            if let Ok(spec) = SpecParser::parse_dsl(&text, folder) {
                *uses = spec.uses.into_iter().map(|r| r.folder).collect();
            }
        }
    }

    fn diff(
        base: &str,
        sha: &str,
        before: &[(String, Vec<String>)],
        after: &[(String, Vec<String>)],
    ) -> GraphDiff {
        let nodes = |side: &[(String, Vec<String>)]| {
            side.iter().map(|(f, _)| f.clone()).collect::<BTreeSet<_>>()
        };
        let edges = |side: &[(String, Vec<String>)]| {
            side.iter()
                .flat_map(|(f, uses)| uses.iter().map(move |u| [f.clone(), u.clone()]))
                .collect::<BTreeSet<_>>()
        };
        let (nb, na, eb, ea) = (nodes(before), nodes(after), edges(before), edges(after));
        GraphDiff {
            base: base.to_string(),
            base_commit: sha.to_string(),
            added_nodes: na.difference(&nb).cloned().collect(),
            removed_nodes: nb.difference(&na).cloned().collect(),
            added_edges: ea.difference(&eb).cloned().collect(),
            removed_edges: eb.difference(&ea).cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_working_tree_with_a_commit() {
        let dir = std::env::temp_dir().join(format!("connor-compare-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .args(args)
                    .current_dir(&dir)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            );
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@t"]);
        run(&["config", "user.name", "t"]);
        let write = |p: &str, c: &str| {
            let path = dir.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        };
        write(".connor.jsonc", "{ \"title\": \"R\", \"oneLiner\": \"r\" }");
        write(
            "old/.connor.jsonc",
            "{ \"title\": \"O\", \"oneLiner\": \"o\" }",
        );
        write(
            "keep/.connor.jsonc",
            "{ \"title\": \"K\", \"oneLiner\": \"k\" }",
        );
        // The base commit has the old plain-DSL file name.
        write("keep/.connor.spec", "component keep\nuses old\n");
        run(&["add", "-A"]);
        run(&["commit", "-qm", "base"]);
        std::fs::remove_dir_all(dir.join("old")).unwrap();
        write(
            "new/.connor.jsonc",
            "{ \"title\": \"N\", \"oneLiner\": \"n\" }",
        );
        std::fs::remove_file(dir.join("keep/.connor.spec")).unwrap();
        write(
            "keep/.connor.md",
            "# K\n\n```connor\ncomponent keep\nuses new\n```\n",
        );
        let diff = CompareHelpers::compare(&dir, "HEAD").unwrap();
        assert_eq!(
            (diff.added_nodes, diff.removed_nodes),
            (vec!["new".to_string()], vec!["old".to_string()])
        );
        let edge = |to: &str| vec![["keep".to_string(), to.to_string()]];
        assert_eq!(
            (diff.added_edges, diff.removed_edges),
            (edge("new"), edge("old"))
        );
        assert!(CompareHelpers::compare(&dir, "--upload-pack=x").is_err());
        assert!(CompareHelpers::compare(&dir, "nope").is_err());
        let worktrees = Command::new("git")
            .args(["worktree", "list"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&worktrees.stdout).lines().count(),
            1,
            "temporary worktree removed"
        );
    }
}
