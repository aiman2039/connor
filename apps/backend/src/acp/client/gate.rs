//! Connor's scope check for the CLI agent's `session/request_permission` calls.
//!
//! Reads inside the repo and edits inside the thread's scope folder are allowed. An edit
//! outside the scope, an edit without a path, a command, a fetch and any other tool ask
//! the user. A mode switch is refused: the session stays in its pinned mode.

use std::path::{Component, Path, PathBuf};

use agent_client_protocol::schema::v1::ToolKind;
use serde::Serialize;
use serde_json::Value;

/// What Connor knows about one tool call of the CLI agent (merged from `tool_call`,
/// `tool_call_update` and the permission request).
#[derive(Clone, Debug, Default)]
pub(super) struct ToolInfo {
    pub kind: Option<ToolKind>,
    pub title: String,
    /// Locations and diff paths.
    pub paths: Vec<PathBuf>,
    pub raw_input: Option<Value>,
}

/// A permission request the user must answer. No answer denies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliAsk {
    pub tool_call_id: String,
    /// `edit`, `execute`, `fetch`, `read`, `other`, ...
    pub kind: String,
    pub title: String,
    /// Repo-relative where possible.
    pub paths: Vec<String>,
    /// The command line, when the agent sent one.
    pub command: Option<String>,
    pub reason: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Allow,
    Deny(String),
    Ask(CliAsk),
}

/// The repo root and the scope folder a CLI thread may write in.
#[derive(Clone, Debug)]
pub struct CliScope {
    root: PathBuf,
    scope: PathBuf,
    /// The scope as written (repo-relative), for messages.
    label: String,
}

impl CliScope {
    /// `scope` is repo-relative (`.` = the whole repo). Both must exist.
    pub fn new(root: &Path, scope: &str) -> std::io::Result<Self> {
        let root = root.canonicalize()?;
        let scope_dir = root.join(scope).canonicalize()?;
        if !scope_dir.starts_with(&root) {
            return Err(std::io::Error::other(format!(
                "scope `{scope}` is outside the repo"
            )));
        }
        Ok(Self {
            root,
            scope: scope_dir,
            label: scope.to_string(),
        })
    }

    /// Where the adapter runs: the scope folder.
    pub fn cwd(&self) -> &Path {
        &self.scope
    }

    pub(super) fn judge(&self, id: &str, info: &ToolInfo) -> Verdict {
        let kind = info.kind.unwrap_or(ToolKind::Other);
        let paths: Vec<PathBuf> = info.paths.iter().map(|p| self.absolute(p)).collect();
        let inside = |dir: &Path| paths.iter().all(|p| p.starts_with(dir));
        let reason = match kind {
            ToolKind::Read | ToolKind::Search | ToolKind::Think => {
                if inside(&self.root) {
                    return Verdict::Allow;
                }
                "reads outside the repo".to_string()
            }
            ToolKind::Edit | ToolKind::Delete | ToolKind::Move => {
                if !paths.is_empty() && inside(&self.scope) {
                    return Verdict::Allow;
                }
                if paths.is_empty() {
                    "an edit without a path".to_string()
                } else {
                    format!("outside the scope `{}`", self.label)
                }
            }
            ToolKind::SwitchMode => {
                return Verdict::Deny(
                    "Connor keeps this session in its pinned approval mode".to_string(),
                );
            }
            ToolKind::Execute => "runs a command".to_string(),
            ToolKind::Fetch => "fetches from the network".to_string(),
            _ => "a tool Connor cannot check".to_string(),
        };
        Verdict::Ask(CliAsk {
            tool_call_id: id.to_string(),
            kind: Self::kind_name(kind).to_string(),
            title: info.title.clone(),
            paths: paths.iter().map(|p| self.shown(p)).collect(),
            command: info
                .raw_input
                .as_ref()
                .and_then(|input| input.get("command"))
                .map(|c| match c {
                    Value::String(s) => s.clone(),
                    Value::Array(parts) => parts
                        .iter()
                        .map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_string))
                        .collect::<Vec<_>>()
                        .join(" "),
                    other => other.to_string(),
                }),
            reason,
        })
    }

    fn kind_name(kind: ToolKind) -> &'static str {
        match kind {
            ToolKind::Read => "read",
            ToolKind::Edit => "edit",
            ToolKind::Delete => "delete",
            ToolKind::Move => "move",
            ToolKind::Search => "search",
            ToolKind::Execute => "execute",
            ToolKind::Think => "think",
            ToolKind::Fetch => "fetch",
            ToolKind::SwitchMode => "switch_mode",
            _ => "other",
        }
    }

    /// Repo-relative when inside the repo.
    fn shown(&self, path: &Path) -> String {
        path.strip_prefix(&self.root).map_or_else(
            |_| path.display().to_string(),
            |rel| {
                let rel = rel.display().to_string();
                if rel.is_empty() { ".".to_string() } else { rel }
            },
        )
    }

    /// `path` made absolute against the scope folder, `.` and `..` removed, and symlinks
    /// of its deepest existing folder resolved, so `a/../../x` and a link out of the repo
    /// do not pass as inside.
    fn absolute(&self, path: &Path) -> PathBuf {
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.scope.join(path)
        };
        let mut clean = PathBuf::new();
        for part in joined.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    clean.pop();
                }
                other => clean.push(other),
            }
        }
        let mut existing = clean.as_path();
        let mut rest = Vec::new();
        while !existing.exists() {
            let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
                return clean;
            };
            rest.push(name.to_os_string());
            existing = parent;
        }
        let Ok(mut real) = existing.canonicalize() else {
            return clean;
        };
        for name in rest.iter().rev() {
            real.push(name);
        }
        real
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope() -> (crate::scope::TestRepo, CliScope) {
        let repo = crate::scope::TestRepo::new("cli-gate");
        std::fs::create_dir_all(repo.join("a")).unwrap();
        std::fs::create_dir_all(repo.join("b")).unwrap();
        let scope = CliScope::new(&repo, "a").unwrap();
        (repo, scope)
    }

    fn info(kind: ToolKind, paths: &[PathBuf]) -> ToolInfo {
        ToolInfo {
            kind: Some(kind),
            title: "t".to_string(),
            paths: paths.to_vec(),
            raw_input: Some(json!({ "command": ["git", "push"] })),
        }
    }

    #[test]
    fn edits_inside_the_scope_pass_and_others_ask() {
        let (repo, scope) = scope();
        let root = repo.canonicalize().unwrap();
        let judge = |kind, paths: &[PathBuf]| scope.judge("c1", &info(kind, paths));
        assert_eq!(
            judge(ToolKind::Edit, &[root.join("a/new.txt")]),
            Verdict::Allow
        );
        assert_eq!(
            judge(ToolKind::Edit, &[PathBuf::from("x/y.txt")]),
            Verdict::Allow
        );
        assert_eq!(
            judge(ToolKind::Read, &[root.join("b/k.txt")]),
            Verdict::Allow
        );
        let Verdict::Ask(ask) = judge(ToolKind::Edit, &[root.join("b/out.txt")]) else {
            panic!("an edit outside the scope must ask");
        };
        assert_eq!(ask.paths, ["b/out.txt"]);
        assert!(ask.reason.contains("scope `a`"), "{}", ask.reason);
        // `..` cannot climb out of the scope.
        assert!(matches!(
            judge(ToolKind::Edit, &[PathBuf::from("../b/x")]),
            Verdict::Ask(_)
        ));
        assert!(matches!(judge(ToolKind::Edit, &[]), Verdict::Ask(_)));
        let Verdict::Ask(run) = judge(ToolKind::Execute, &[]) else {
            panic!("commands ask");
        };
        assert_eq!(run.command.as_deref(), Some("git push"));
        assert!(matches!(
            judge(ToolKind::Read, &[PathBuf::from("/etc/hosts")]),
            Verdict::Ask(_)
        ));
        assert!(matches!(judge(ToolKind::SwitchMode, &[]), Verdict::Deny(_)));
    }
}
