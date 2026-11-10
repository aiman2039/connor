//! Connor's scope check for the CLI agent's `session/request_permission` calls.
//!
//! Reads inside the repo and edits inside the thread's scope folder are allowed. An edit
//! outside the scope, an edit without a path, a command, a fetch and any other tool ask
//! the user. A mode switch is refused: the session stays in its pinned mode.

use std::path::{Component, Path, PathBuf};

use agent_client_protocol::schema::v1::ToolKind;
use serde::Serialize;
use serde_json::Value;

use crate::agent::Approval;
use crate::api::BASELINE_FILE;
use crate::check::EvidenceGuard;
use crate::scope::{META_FILE, ScopeHelpers};
use crate::spec::SPEC_FILE;

/// What Connor knows about one tool call of the CLI agent (merged from `tool_call`,
/// `tool_call_update` and the permission request).
#[derive(Clone, Debug, Default)]
pub(super) struct ToolInfo {
    pub kind: Option<ToolKind>,
    pub title: String,
    /// Locations and diff paths.
    pub paths: Vec<PathBuf>,
    pub raw_input: Option<Value>,
    /// New file texts the agent sent as diffs, by path.
    pub diffs: Vec<(PathBuf, String)>,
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

impl CliAsk {
    /// The request as one of Connor's approvals, so the web UI and the TUI show it with
    /// their usual prompt: an edit with a path is a write, a command is a command, and
    /// any other tool shows as a tool call of the CLI agent (`server` = `cli`).
    pub fn approval(&self) -> Approval {
        match (self.kind.as_str(), self.paths.first(), &self.command) {
            ("edit" | "delete" | "move", Some(path), _) => Approval::Write {
                path: path.clone(),
                reason: format!("{}: {}", self.title, self.reason),
            },
            (_, _, Some(command)) => Approval::Command {
                argv: shlex::split(command).unwrap_or_else(|| vec![command.clone()]),
            },
            _ => Approval::Mcp {
                server: "cli".to_string(),
                tool: format!("{} ({})", self.title, self.kind),
                input: serde_json::json!({ "paths": self.paths, "reason": self.reason }),
            },
        }
    }
}

/// An edit Connor's own write rules guard.
enum Guarded {
    Refuse(String),
    Ask(String),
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
    /// A one-shot ask ([`super::CliOneShot`]): every permission request is refused.
    read_only: bool,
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
            read_only: false,
        })
    }

    /// `dir` as the whole repo and scope, with every permission request refused: reads,
    /// writes, commands, fetches and other tools.
    pub fn read_only(dir: &Path) -> std::io::Result<Self> {
        Ok(Self {
            read_only: true,
            ..Self::new(dir, ".")?
        })
    }

    /// Where the adapter runs: the scope folder.
    pub fn cwd(&self) -> &Path {
        &self.scope
    }

    pub(super) fn judge(&self, id: &str, info: &ToolInfo) -> Verdict {
        if self.read_only {
            return Verdict::Deny("a one-shot ask is read-only: no tools".to_string());
        }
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
                if let Some(guarded) = self.guarded(&paths, info) {
                    match guarded {
                        Guarded::Refuse(reason) => return Verdict::Deny(reason),
                        Guarded::Ask(reason) => reason,
                    }
                } else if !paths.is_empty() && inside(&self.scope) {
                    return Verdict::Allow;
                } else if paths.is_empty() {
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

    /// The rules Connor's own write tool applies inside the scope too: a component's
    /// `.connor.md` / `.connor.jsonc` and `connor-api.json` need approval, an agent never
    /// changes the owner's review fields, and a change to a test behind a `holds` statement
    /// needs approval (checked when the agent sent the new text as a diff).
    fn guarded(&self, paths: &[PathBuf], info: &ToolInfo) -> Option<Guarded> {
        for path in paths {
            let Ok(rel) = path.strip_prefix(&self.root) else {
                continue;
            };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let new = info
                .diffs
                .iter()
                .find(|(p, _)| self.absolute(p) == *path)
                .map(|(_, text)| text.as_str());
            let old = std::fs::read_to_string(path).ok();
            if name == META_FILE
                && let Some(new) = new
                && let Some(field) = ScopeHelpers::review_field_changed(old.as_deref(), new)
            {
                return Some(Guarded::Refuse(format!(
                    "agents cannot change `{field}` in `{META_FILE}`: only the owner approves a component"
                )));
            }
            if name == META_FILE || name == SPEC_FILE {
                return Some(Guarded::Ask(format!(
                    "`{name}` defines the component; changes need approval"
                )));
            }
            if rel == BASELINE_FILE {
                return Some(Guarded::Ask(format!(
                    "`{rel}` is the approved public API; changes need approval"
                )));
            }
            if let (Some(old), Some(new)) = (old.as_deref(), new) {
                let changed = EvidenceGuard::changed_statements(&self.root, &rel, old, new);
                if !changed.is_empty() {
                    return Some(Guarded::Ask(format!(
                        "`{rel}` holds the test that proves {}; changes need approval",
                        changed
                            .iter()
                            .map(|s| format!("\"{s}\""))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
            }
        }
        None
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
            diffs: Vec::new(),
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
        // The component's spec and the API baseline ask even inside the scope.
        let Verdict::Ask(spec) = judge(ToolKind::Edit, &[root.join("a/.connor.md")]) else {
            panic!("a spec edit must ask");
        };
        assert!(
            spec.reason.contains("defines the component"),
            "{}",
            spec.reason
        );
        assert!(matches!(
            judge(ToolKind::Edit, &[root.join("connor-api.json")]),
            Verdict::Ask(_)
        ));
        // A diff that changes the owner's review fields is refused.
        std::fs::write(root.join("a/.connor.jsonc"), "{ \"status\": \"draft\" }").unwrap();
        let mut meta = info(ToolKind::Edit, &[root.join("a/.connor.jsonc")]);
        meta.diffs = vec![(
            root.join("a/.connor.jsonc"),
            "{ \"status\": \"approved\" }".to_string(),
        )];
        assert!(matches!(scope.judge("c2", &meta), Verdict::Deny(_)));
    }

    #[test]
    fn a_read_only_scope_refuses_every_request() {
        let repo = crate::scope::TestRepo::new("cli-gate-read-only");
        let scope = CliScope::read_only(&repo).unwrap();
        let inside = repo.canonicalize().unwrap().join("f.txt");
        for kind in [
            ToolKind::Read,
            ToolKind::Search,
            ToolKind::Edit,
            ToolKind::Delete,
            ToolKind::Execute,
            ToolKind::Fetch,
            ToolKind::Other,
        ] {
            let verdict = scope.judge("c1", &info(kind, std::slice::from_ref(&inside)));
            assert!(matches!(verdict, Verdict::Deny(_)), "{kind:?}: {verdict:?}");
        }
    }
}
