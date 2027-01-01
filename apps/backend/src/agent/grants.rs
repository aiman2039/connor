//! What "allow always" remembered for a thread, and how to take it back. `/scope` in the
//! TUI uses [`GrantHelpers`]. Grants only widen through approvals; nothing here widens a scope.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::thread::AgentThread;
use crate::scope::{META_FILE, ScopeHelpers};
use crate::spec::{SPEC_FILE, SpecParser};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantKind {
    /// A folder a write widened the scope to.
    Path,
    /// An exact command allowed in the sandbox.
    Command,
    /// An exact command allowed without the sandbox.
    Unsandboxed,
    /// An MCP server tool.
    Mcp,
    /// A host `web_fetch` may read.
    Web,
}

impl GrantKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Command => "command",
            Self::Unsandboxed => "unsandboxed",
            Self::Mcp => "mcp",
            Self::Web => "web",
        }
    }
}

/// One remembered approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub kind: GrantKind,
    /// The key to revoke it: the folder for a path, the argv as a JSON array for a
    /// command, `["server","tool"]` for an MCP tool, the host for a web page.
    pub value: String,
    /// For people: `apps/cli`, `cargo test -p x`, `docs: search`.
    pub label: String,
}

/// One component on the way from the repo root to the scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeLink {
    pub folder: String,
    pub title: Option<String>,
    pub one_liner: Option<String>,
}

/// What `/scope` in the TUI shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeView {
    pub scope: String,
    /// The scope before "allow always" widened it; `None` = not widened.
    pub base_scope: Option<String>,
    /// Components from the root down to the scope (folders with a `.connor.jsonc`).
    pub chain: Vec<ScopeLink>,
    /// What the agent may write without asking, in words.
    pub writable: Vec<String>,
    pub grants: Vec<Grant>,
}

#[derive(Debug, thiserror::Error)]
pub enum GrantError {
    #[error("no `{kind}` grant `{value}` on this thread", kind = .kind.as_str())]
    NotFound { kind: GrantKind, value: String },
}

pub struct GrantHelpers;

impl GrantHelpers {
    /// Every remembered approval: paths, commands, unsandboxed commands, MCP tools,
    /// web hosts.
    pub fn list(thread: &AgentThread) -> Vec<Grant> {
        let paths = thread.scope_grants.iter().map(|folder| Grant {
            kind: GrantKind::Path,
            value: folder.clone(),
            label: folder.clone(),
        });
        let commands = thread
            .allowed_commands
            .iter()
            .map(|argv| Self::command(GrantKind::Command, argv));
        let unsandboxed = thread
            .unsandboxed_commands
            .iter()
            .map(|argv| Self::command(GrantKind::Unsandboxed, argv));
        let mcp = thread.allowed_mcp_tools.iter().map(|(server, tool)| Grant {
            kind: GrantKind::Mcp,
            value: Self::json(&[server.as_str(), tool.as_str()]),
            label: format!("{server}: {tool}"),
        });
        let web = thread.allowed_web_hosts.iter().map(|host| Grant {
            kind: GrantKind::Web,
            value: host.clone(),
            label: host.clone(),
        });
        paths
            .chain(commands)
            .chain(unsandboxed)
            .chain(mcp)
            .chain(web)
            .collect()
    }

    /// Forgets one grant. A path grant narrows the scope back to the common ancestor of
    /// the base scope and the paths that are left.
    pub fn revoke(
        thread: &mut AgentThread,
        kind: GrantKind,
        value: &str,
    ) -> Result<Grant, GrantError> {
        let grant = Self::list(thread)
            .into_iter()
            .find(|g| g.kind == kind && g.value == value)
            .ok_or_else(|| GrantError::NotFound {
                kind,
                value: value.to_string(),
            })?;
        match kind {
            GrantKind::Path => {
                thread.scope_grants.remove(value);
                thread.scope = Self::rescope(thread);
            }
            GrantKind::Command => {
                thread.allowed_commands.remove(&Self::argv(value));
            }
            GrantKind::Unsandboxed => {
                thread.unsandboxed_commands.remove(&Self::argv(value));
            }
            GrantKind::Web => {
                thread.allowed_web_hosts.remove(value);
            }
            GrantKind::Mcp => {
                if let [server, tool] = Self::argv(value).as_slice() {
                    thread
                        .allowed_mcp_tools
                        .remove(&(server.clone(), tool.clone()));
                }
            }
        }
        Ok(grant)
    }

    /// "Allow always" on a write into `folder`: remembers the folder when it is outside the
    /// base scope and widens the scope. Returns true when the scope changed.
    pub(crate) fn grant_path(thread: &mut AgentThread, folder: &str) -> bool {
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let base = thread
            .base_scope
            .get_or_insert_with(|| thread.scope.clone())
            .clone();
        if !Self::contains(&base, &folder) {
            thread.scope_grants.insert(folder.clone());
        }
        let widened = Self::common_ancestor(&thread.scope, &folder);
        if widened == thread.scope {
            return false;
        }
        thread.scope = widened;
        true
    }

    /// The scope after "allow always" on a write to `path`: the folder the agent may then
    /// write in without asking. `None` when the grant would change nothing.
    pub fn widened_scope(scope: &str, path: &str) -> Option<String> {
        let folder = path.rsplit_once('/').map_or(".", |(dir, _)| dir);
        let widened = Self::common_ancestor(scope, folder);
        (widened != ScopeHelpers::normalize_rel_folder(scope)).then_some(widened)
    }

    /// The scope, its component chain, what may be written, and the grants.
    pub fn scope_view(workspace_root: &Path, thread: &AgentThread) -> ScopeView {
        let scope = ScopeHelpers::normalize_rel_folder(&thread.scope);
        let chain = ScopeHelpers::folder_chain(&scope)
            .into_iter()
            .filter_map(|folder| {
                let meta = ScopeHelpers::read_connor_meta(workspace_root, &folder)
                    .ok()
                    .flatten()?;
                Some(ScopeLink {
                    one_liner: SpecParser::summary(
                        workspace_root,
                        &folder,
                        meta.one_liner.as_deref(),
                    ),
                    folder,
                    title: meta.title,
                })
            })
            .collect();
        ScopeView {
            writable: Self::writable(&scope),
            base_scope: thread.base_scope.clone().filter(|base| *base != scope),
            chain,
            grants: Self::list(thread),
            scope,
        }
    }

    fn writable(scope: &str) -> Vec<String> {
        let place = if scope == "." {
            "every file in the repo".to_string()
        } else {
            format!("files under {scope}/")
        };
        vec![
            place,
            format!(
                "except {META_FILE} and {SPEC_FILE} files (they define components; ask mode only)"
            ),
            "commands: only the ones allowed always (below); others ask".to_string(),
        ]
    }

    fn rescope(thread: &AgentThread) -> String {
        let base = thread
            .base_scope
            .clone()
            .unwrap_or_else(|| thread.scope.clone());
        thread
            .scope_grants
            .iter()
            .fold(base, |scope, folder| Self::common_ancestor(&scope, folder))
    }

    fn contains(scope: &str, folder: &str) -> bool {
        scope == "." || folder == scope || folder.starts_with(&format!("{scope}/"))
    }

    pub(crate) fn common_ancestor(a: &str, b: &str) -> String {
        let a = ScopeHelpers::normalize_rel_folder(a);
        let b = ScopeHelpers::normalize_rel_folder(b);
        let shared: Vec<&str> = a
            .split('/')
            .zip(b.split('/'))
            .take_while(|(x, y)| x == y && *x != ".")
            .map(|(x, _)| x)
            .collect();
        if shared.is_empty() {
            ".".to_string()
        } else {
            shared.join("/")
        }
    }

    fn command(kind: GrantKind, argv: &[String]) -> Grant {
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        Grant {
            kind,
            value: Self::json(&words),
            label: words
                .iter()
                .map(|w| {
                    if w.is_empty() || w.contains(char::is_whitespace) {
                        format!("'{w}'")
                    } else {
                        (*w).to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    fn json(items: &[&str]) -> String {
        serde_json::to_string(items).unwrap_or_default()
    }

    fn argv(value: &str) -> Vec<String> {
        serde_json::from_str(value).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(scope: &str) -> AgentThread {
        AgentThread::new("t".into(), scope.into(), "g".into())
    }

    #[test]
    fn path_grants_widen_and_revoke_narrows_back() {
        let mut t = thread("apps/cli/src");
        assert!(GrantHelpers::grant_path(&mut t, "apps/backend/src"));
        assert_eq!(t.scope, "apps");
        // Inside the base scope: nothing to remember.
        assert!(!GrantHelpers::grant_path(&mut t, "apps/cli/src/tui"));
        assert!(!GrantHelpers::grant_path(&mut t, "apps/frontend"));
        let paths: Vec<String> = GrantHelpers::list(&t)
            .into_iter()
            .map(|g| g.value)
            .collect();
        assert_eq!(paths, ["apps/backend/src", "apps/frontend"]);

        GrantHelpers::revoke(&mut t, GrantKind::Path, "apps/backend/src").unwrap();
        assert_eq!(t.scope, "apps");
        GrantHelpers::revoke(&mut t, GrantKind::Path, "apps/frontend").unwrap();
        assert_eq!(t.scope, "apps/cli/src");
        assert!(matches!(
            GrantHelpers::revoke(&mut t, GrantKind::Path, "apps/frontend"),
            Err(GrantError::NotFound { .. })
        ));
    }

    #[test]
    fn commands_and_mcp_tools_list_and_revoke() {
        let mut t = thread("a");
        t.allowed_commands.insert(vec![
            "cargo".into(),
            "test".into(),
            "-p".into(),
            "a b".into(),
        ]);
        t.unsandboxed_commands
            .insert(vec!["npm".into(), "i".into()]);
        t.allowed_mcp_tools.insert(("docs".into(), "search".into()));
        t.allowed_web_hosts.insert("example.com".into());
        let grants = GrantHelpers::list(&t);
        let labels: Vec<&str> = grants.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "cargo test -p 'a b'",
                "npm i",
                "docs: search",
                "example.com"
            ]
        );
        for grant in &grants {
            GrantHelpers::revoke(&mut t, grant.kind, &grant.value).unwrap();
        }
        assert!(GrantHelpers::list(&t).is_empty());
        assert!(t.allowed_commands.is_empty() && t.allowed_mcp_tools.is_empty());
        assert!(t.allowed_web_hosts.is_empty());
    }

    #[test]
    fn scope_view_lists_components_root_to_scope() {
        let root = crate::scope::TestRepo::new("grants");
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::write(root.join(META_FILE), r#"{"title":"R","oneLiner":"root"}"#).unwrap();
        std::fs::write(root.join("a/b").join(META_FILE), r#"{"oneLiner":"bee"}"#).unwrap();
        let mut t = thread("a/b/c");
        GrantHelpers::grant_path(&mut t, "a/x");
        let view = GrantHelpers::scope_view(&root, &t);
        assert_eq!(view.scope, "a");
        assert_eq!(view.base_scope.as_deref(), Some("a/b/c"));
        let chain: Vec<(&str, Option<&str>)> = view
            .chain
            .iter()
            .map(|l| (l.folder.as_str(), l.one_liner.as_deref()))
            .collect();
        assert_eq!(chain, [(".", Some("root"))]);
        let narrow = GrantHelpers::scope_view(&root, &thread("a/b/c"));
        assert_eq!(narrow.chain.len(), 2);
        assert_eq!(narrow.chain[1].one_liner.as_deref(), Some("bee"));
        assert!(narrow.writable[0].contains("a/b/c/"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn common_ancestor_cases() {
        assert_eq!(GrantHelpers::common_ancestor("a/b/c", "a/b/d"), "a/b");
        assert_eq!(GrantHelpers::common_ancestor("a", "b"), ".");
        assert_eq!(GrantHelpers::common_ancestor("a", "a/x"), "a");
        assert_eq!(GrantHelpers::common_ancestor(".", "a"), ".");
        let widened = GrantHelpers::widened_scope("src/delivery", "src/queue/mod.rs");
        assert_eq!(widened.as_deref(), Some("src"));
        assert_eq!(GrantHelpers::widened_scope("src", "src/queue/mod.rs"), None);
        let root = GrantHelpers::widened_scope("src", "README.md");
        assert_eq!(root.as_deref(), Some("."));
    }
}
