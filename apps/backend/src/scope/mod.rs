use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use petgraph::graph::{DiGraph, NodeIndex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::BackendError;

pub mod atomic;
pub mod child_env;
pub mod git;
#[cfg(test)]
pub(crate) mod test_skip;
pub mod trust;

mod test_repo;
pub use atomic::{AtomicFile, ConnorMetaLock};
pub use child_env::{CONNOR_SECRETS, ChildEnv};
pub use git::GitHelpers;
pub use test_repo::TestRepo;
pub use trust::{RepoTrust, TRUST_ENV};

/// File name of a component's JSONC metadata. A folder with this file is a component.
pub const META_FILE: &str = ".connor.jsonc";

/// Build output and vendored code, skipped even when not git-ignored.
const SKIPPED_DIRS: [&str; 2] = ["target", "node_modules"];

/// Whether a human accepted a component's description. Stored in `.connor.jsonc`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComponentStatus {
    #[default]
    Draft,
    Approved,
}

/// How a component's description relates to the current code facts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Freshness {
    /// No `factsHash`: the description was never reviewed against the code.
    #[default]
    Unreviewed,
    Fresh,
    /// The facts changed since the review. `reason` is e.g. "edges 3→4, files changed".
    Stale {
        reason: String,
    },
}

impl Freshness {
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::Stale { .. })
    }

    pub fn stale_reason(&self) -> Option<&str> {
        match self {
            Self::Stale { reason } => Some(reason),
            Self::Unreviewed | Self::Fresh => None,
        }
    }
}

/// Per-folder `.connor.jsonc` metadata file stored alongside `AGENTS.md`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnorFolderMeta {
    pub title: Option<String>,
    pub one_liner: Option<String>,
    pub paragraph: Option<String>,
    #[serde(default)]
    pub spec: Vec<String>,
    #[serde(default)]
    pub status: Option<ComponentStatus>,
    #[serde(default)]
    pub declared_deps: Vec<String>,
    #[serde(default)]
    pub inferred_edges: Vec<InferredEdgeMeta>,
    /// Suppressions for `connor check` findings. Each one needs a reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<AllowEntry>,
    /// Text wrapped around the agent's system prompt and user prompts for threads scoped
    /// here or below.
    #[serde(default, skip_serializing_if = "PromptWrap::is_empty")]
    pub prompt: PromptWrap,
    /// Always-on rules for threads scoped here or below, sent every turn after this
    /// folder's AGENTS.md.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
    /// Commands run on agent loop events for threads scoped here or below.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<HookEntry>,
    /// Commands that verify this component (tests, lint). Run when an agent turn that
    /// wrote here ends; a failure warns the model, it never blocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<ComponentCheck>,
    /// MCP servers whose tools the agent may call (each call needs user approval), for
    /// threads scoped here or below. A deeper folder replaces a server of the same name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, McpServerConfig>,
    /// Root only: commands for thread worktrees (`setup`, `archive`, `run.<name>`).
    #[serde(default, skip_serializing_if = "WorktreeScripts::is_empty")]
    pub scripts: WorktreeScripts,
    /// Root only: git-ignored paths (such as `.env`) copied from the main checkout into a
    /// new thread worktree, before `scripts.setup`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copy: Vec<String>,
    /// Fingerprint of the code facts (dependencies, public items, manifest packages) the
    /// description was approved against. Differs from the current one = stale. Written
    /// only by the owner (`connor approve`), never by an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts_hash: Option<String>,
    /// The facts behind `factsHash`, so a finding can name what changed. Written with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<ApprovedFacts>,
}

/// The code facts a component's description was approved against.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedFacts {
    /// Component folders it depends on (the same dependencies as `connor check`).
    #[serde(default)]
    pub uses: Vec<String>,
    /// Its top-level public Rust items, as `<kind> <name>`.
    #[serde(default)]
    pub items: Vec<String>,
    /// Its manifest packages, as `cargo|<section>|<name>` or `npm|<section>|<name>`.
    #[serde(default)]
    pub packages: Vec<String>,
}

/// `.connor.jsonc` `scripts` of the root folder: commands run in a thread worktree, only
/// in a trusted repo.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeScripts {
    /// Runs in a new worktree before the thread's first model call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<ScriptCommand>,
    /// Runs in the worktree before it is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<ScriptCommand>,
    /// Named actions (such as a dev server) the user starts and stops in a worktree. They
    /// have no time limit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub run: BTreeMap<String, ScriptCommand>,
    /// Time limit of each `setup` and `archive` script. Default 900.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

impl WorktreeScripts {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// A script: a string runs with `sh -c`, an array is an argv run without a shell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScriptCommand {
    Shell(String),
    Argv(Vec<String>),
}

impl ScriptCommand {
    /// The program and its arguments; empty for an empty command.
    pub fn argv(&self) -> Vec<String> {
        match self {
            Self::Shell(script) if script.trim().is_empty() => Vec::new(),
            Self::Shell(script) => vec!["sh".to_string(), "-c".to_string(), script.clone()],
            Self::Argv(argv) => argv.clone(),
        }
    }
}

/// One `.connor.jsonc` `mcp` entry: a stdio MCP server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    /// Program and arguments, run from the repo root without a shell.
    pub command: Vec<String>,
    /// Extra environment variables for the server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Only these tools are given to the model. Absent = all tools of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Seconds to start the server and list its tools. Default 20.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_timeout_secs: Option<u64>,
    /// Seconds for one tool call. Default 60.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_timeout_secs: Option<u64>,
}

/// One `.connor.jsonc` `checks` entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentCheck {
    /// Program and arguments, run from the repo root without a shell.
    pub command: Vec<String>,
    /// Default 300.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// `.connor.jsonc` `prompt`: fixed text around prompts. Every field is optional.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptWrap {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_suffix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_suffix: String,
}

impl PromptWrap {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Merges the wraps of every folder root → `scope`: each field joins the non-empty
    /// values with a blank line, root first.
    pub fn collect(workspace_root: &Path, scope: &str) -> Self {
        let wraps: Vec<Self> = ScopeHelpers::folder_chain(scope)
            .iter()
            .filter_map(|f| {
                ScopeHelpers::read_connor_meta(workspace_root, f)
                    .ok()
                    .flatten()
            })
            .map(|m| m.prompt)
            .collect();
        let join = |pick: fn(&Self) -> &String| {
            wraps
                .iter()
                .map(pick)
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.trim().to_string())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        Self {
            system_prefix: join(|w| &w.system_prefix),
            system_suffix: join(|w| &w.system_suffix),
            user_prefix: join(|w| &w.user_prefix),
            user_suffix: join(|w| &w.user_suffix),
        }
    }

    /// The non-empty wraps on the chain root → `scope`, with their folders, for showing
    /// where each piece of text comes from.
    pub fn sources(workspace_root: &Path, scope: &str) -> Vec<(String, Self)> {
        ScopeHelpers::folder_chain(scope)
            .into_iter()
            .filter_map(|f| {
                let meta = ScopeHelpers::read_connor_meta(workspace_root, &f)
                    .ok()
                    .flatten()?;
                (!meta.prompt.is_empty()).then_some((f, meta.prompt))
            })
            .collect()
    }

    /// `text` with the user prefix and suffix around it.
    pub fn wrap_user(&self, text: &str) -> String {
        let mut out = String::new();
        if !self.user_prefix.is_empty() {
            out.push_str(&self.user_prefix);
            out.push_str("\n\n");
        }
        out.push_str(text);
        if !self.user_suffix.is_empty() {
            out.push_str("\n\n");
            out.push_str(&self.user_suffix);
        }
        out
    }
}

/// When a hook runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Before a user message is sent. Can block it or add context.
    UserPromptSubmit,
    /// Before a tool call runs. Can block it (the model sees the reason).
    PreTool,
    /// After a tool call. Can add context to its result.
    PostTool,
    /// When the model ends its turn. Can send it back to work with a reason.
    TurnEnd,
    /// Before Connor asks the user to allow a write, a command or an MCP call. Can deny it;
    /// a hook in the user's own settings can also allow it.
    PermissionRequest,
    /// The thread waits for the user's answer. Only told.
    Notification,
    /// Before the first message of a thread in this process. Can add context.
    SessionStart,
    /// The thread was closed, its delegated run ended, or Connor stops. Only told.
    SessionEnd,
    /// Before older messages become a summary. Its context tells the summary what to keep.
    PreCompact,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UserPromptSubmit => "user_prompt_submit",
            Self::PreTool => "pre_tool",
            Self::PostTool => "post_tool",
            Self::TurnEnd => "turn_end",
            Self::PermissionRequest => "permission_request",
            Self::Notification => "notification",
            Self::SessionStart => "session_start",
            Self::SessionEnd => "session_end",
            Self::PreCompact => "pre_compact",
        }
    }

    /// A block (exit 2) means something for this event.
    pub fn can_block(self) -> bool {
        matches!(
            self,
            Self::UserPromptSubmit
                | Self::PreTool
                | Self::PostTool
                | Self::TurnEnd
                | Self::PermissionRequest
        )
    }
}

/// One hook in `.connor.jsonc` `hooks`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEntry {
    pub event: HookEvent,
    /// Program and arguments, run from the repo root without a shell.
    pub command: Vec<String>,
    /// For `pre_tool`, `post_tool` and `permission_request`: only these tools. Empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// The folder of the user's own settings file that lists the hook; it runs there.
    /// `None` = the repo's `.connor.jsonc` lists it. Never read from a file.
    #[serde(skip)]
    pub home: Option<PathBuf>,
}

/// One `connor check` suppression, stored in the `.connor.jsonc` of the component that owns
/// the finding.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowEntry {
    /// Diagnostic code, e.g. `C0004`.
    pub code: String,
    /// What the finding is about: the dependency folder, or the folder without `.connor.jsonc`.
    pub target: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// Last day (`YYYY-MM-DD`, UTC) the entry covers its finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The issue that tracks the end of the exception: `#123` or a link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferredEdgeMeta {
    pub to: String,
    pub label: String,
    pub data_type: Option<String>,
    /// Required `file:line` citation for Archify-style evidence validation.
    pub evidence: String,
    #[serde(default)]
    pub approved: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowNode {
    pub id: String,
    pub slug: String,
    pub folder: String,
    pub parent: Option<String>,
    pub title: String,
    pub one_liner: String,
    pub paragraph: String,
    pub spec: Vec<String>,
    pub has_agents_md: bool,
    pub has_connor_file: bool,
    /// `status` from `.connor.jsonc`; `draft` when absent.
    #[serde(default)]
    pub status: ComponentStatus,
    /// The description against the current code facts (components mode).
    #[serde(default)]
    pub freshness: Freshness,
    pub x: f64,
    pub y: f64,
    /// `folder`, `file`, or a symbol kind such as `fn`, `struct`, `class`.
    #[serde(default = "default_node_kind")]
    pub kind: String,
    /// 1-based line number for symbol nodes.
    #[serde(default)]
    pub line: Option<u32>,
    /// Detected language label for file nodes.
    #[serde(default)]
    pub language: Option<String>,
    /// Direct entry count for folder nodes.
    #[serde(default)]
    pub child_count: usize,
    /// Line count for file nodes; summed line count for folder nodes.
    #[serde(default)]
    pub loc: usize,
    /// Signature text for symbol nodes (from SCIP or tree-sitter).
    #[serde(default)]
    pub signature: Option<String>,
    /// True for entry points (HTTP routes, `main`, public APIs).
    #[serde(default)]
    pub entry: bool,
    /// Component role for filtering (`rust-crate`, `rust-module`, `ts-package`, `root`,
    /// `folder`); set on component nodes only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

fn default_node_kind() -> String {
    "folder".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub label: Option<String>,
    pub evidence: Option<String>,
    pub inferred: bool,
    /// Type or signature that crosses this edge, when known.
    #[serde(default)]
    pub data_type: Option<String>,
    /// Components mode: where the component pair of this edge is known from. Empty in
    /// the other modes.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub marks: BTreeSet<EdgeMark>,
}

/// Where a chart edge is known from. An edge can carry more than one mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EdgeMark {
    /// A `uses` line or a flow step in a `.connor.md`.
    Declared,
    /// A SCIP reference, or an HTTP route to its handler.
    Code,
    /// An edge of an imported runtime trace (`RuntimeEdge`). The server keeps no trace,
    /// so the client adds this mark.
    Runtime,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoGraphSnapshot {
    pub workspace_root: String,
    pub nodes: Vec<FlowNode>,
    pub edges: Vec<FlowEdge>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteGateDecision {
    Allowed,
    RequiresApproval {
        target_path: String,
        active_scope: String,
        reason: String,
    },
}

pub struct WriteCheckInput<'a> {
    pub workspace_root: &'a Path,
    pub active_scope_folder: &'a str,
    pub candidate_path: &'a str,
    pub approved_once_paths: &'a BTreeSet<String>,
}

struct SaveConnorMetaInput<'a> {
    workspace_root: &'a Path,
    folder: &'a str,
    meta: &'a ConnorFolderMeta,
}

/// The one rule for secret file names. See [`ScopeHelpers::secret_name`].
pub(crate) const SECRET_NAME_PREFIX: &str = ".env";

pub struct ScopeHelpers;

impl ScopeHelpers {
    /// True for a file or folder name that holds secrets by convention (`.env*`). The
    /// explorer hides these names, the agent's `read_file` refuses them, and the command
    /// sandbox denies them (from [`SECRET_NAME_PREFIX`]).
    #[must_use]
    pub fn secret_name(name: &str) -> bool {
        name.starts_with(SECRET_NAME_PREFIX)
    }

    /// Normalizes a relative scope folder (`"."` for root, or `"crates/core"`).
    #[must_use]
    pub fn normalize_rel_folder(folder: &str) -> String {
        let trimmed = folder.trim().trim_matches('/');
        if trimmed.is_empty() || trimmed == "." {
            ".".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// Refuses a `folder` that leaves the repo: an absolute
    /// path, `..`, or a symlink out of the repo. The folder may not exist yet.
    pub fn check_folder_in_repo(workspace_root: &Path, folder: &str) -> Result<(), BackendError> {
        let normalized = Self::normalize_rel_folder(folder);
        let bad = |reason: &str| BackendError::InvalidPath {
            reason: format!("`{folder}`: {reason}"),
        };
        let inside = Path::new(&normalized)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if Path::new(folder.trim()).is_absolute() || !inside {
            return Err(bad("not a repo-relative folder"));
        }
        let root = workspace_root
            .canonicalize()
            .map_err(|source| BackendError::Io {
                path: workspace_root.display().to_string(),
                source,
            })?;
        let dir = root.join(&normalized);
        let existing = dir.ancestors().find(|a| a.exists()).unwrap_or(&root);
        match existing.canonicalize() {
            Ok(real) if real.starts_with(&root) => Ok(()),
            _ => Err(bad("outside the repo")),
        }
    }

    /// Evaluates whether a write to `candidate_path` is inside `active_scope_folder`.
    /// Reads are always allowed across the workspace; writes outside the scope pause for approval.
    #[must_use]
    pub fn check_write_gate(input: &WriteCheckInput<'_>) -> WriteGateDecision {
        let WriteCheckInput {
            workspace_root,
            active_scope_folder,
            candidate_path,
            approved_once_paths,
        } = *input;

        let normalized_scope = Self::normalize_rel_folder(active_scope_folder);
        let rel_target = Self::to_workspace_relative(workspace_root, candidate_path);

        if rel_target.starts_with("..") {
            let shown = if Path::new(candidate_path).is_absolute() {
                candidate_path.to_string()
            } else {
                rel_target
            };
            return WriteGateDecision::RequiresApproval {
                target_path: shown,
                active_scope: normalized_scope,
                reason: "Path is outside the workspace root.".to_string(),
            };
        }

        if approved_once_paths.contains(&rel_target) || normalized_scope == "." {
            return WriteGateDecision::Allowed;
        }

        let in_scope = rel_target == normalized_scope
            || rel_target.starts_with(&format!("{normalized_scope}/"));

        if in_scope {
            WriteGateDecision::Allowed
        } else {
            WriteGateDecision::RequiresApproval {
                target_path: rel_target,
                active_scope: normalized_scope,
                reason: "Write target is outside the active component scope folder.".to_string(),
            }
        }
    }

    /// Collects the `AGENTS.md` chain from the workspace root down to `scope_folder`.
    /// Child `AGENTS.md` files deeper than `scope_folder` are NOT auto-injected.
    #[must_use]
    pub fn collect_agents_chain(
        workspace_root: &Path,
        scope_folder: &str,
    ) -> Vec<(String, String, String)> {
        Self::folder_chain(scope_folder)
            .iter()
            .flat_map(|folder| Self::folder_rules(workspace_root, folder))
            .map(|(label, content)| {
                let digest = Self::sha256_hex(&content);
                (label, content, digest)
            })
            .collect()
    }

    /// Rule sources of one folder, in order: `AGENTS.md` (else `CLAUDE.md`, else
    /// `.cursor/rules/*` or `.cursorrules`), then `AGENTS.override.md`, then the
    /// `.connor.jsonc` `rules`. Labels are repo-relative paths.
    pub fn folder_rules(workspace_root: &Path, folder: &str) -> Vec<(String, String)> {
        let dir = if folder == "." {
            workspace_root.to_path_buf()
        } else {
            workspace_root.join(folder)
        };
        let label = |name: &str| {
            if folder == "." {
                name.to_string()
            } else {
                format!("{folder}/{name}")
            }
        };
        let read = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .ok()
                .filter(|t| !t.trim().is_empty())
        };
        let mut out = Vec::new();
        if let Some(text) = read("AGENTS.md") {
            out.push((label("AGENTS.md"), text));
        } else if let Some(text) = read("CLAUDE.md") {
            out.push((label("CLAUDE.md"), text));
        } else {
            let mut cursor: Vec<std::path::PathBuf> = std::fs::read_dir(dir.join(".cursor/rules"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "md" || x == "mdc"))
                .collect();
            cursor.sort();
            for path in cursor {
                let name = path
                    .file_name()
                    .map_or_default(|n| n.to_string_lossy().to_string());
                if let Some(text) = read(&format!(".cursor/rules/{name}")) {
                    out.push((label(&format!(".cursor/rules/{name}")), text));
                }
            }
            if out.is_empty()
                && let Some(text) = read(".cursorrules")
            {
                out.push((label(".cursorrules"), text));
            }
        }
        if let Some(text) = read("AGENTS.override.md") {
            out.push((label("AGENTS.override.md"), text));
        }
        if let Ok(Some(meta)) = Self::read_connor_meta(workspace_root, folder)
            && !meta.rules.is_empty()
        {
            let mut text = String::new();
            for rule in &meta.rules {
                text.push_str("- ");
                text.push_str(rule.trim());
                text.push('\n');
            }
            out.push((label(&format!("{META_FILE} rules")), text));
        }
        out
    }

    /// Every folder git does not ignore, repo-relative and sorted (`.` first). Hidden
    /// folders, `target` and `node_modules` are skipped; the global git ignore file is not
    /// read, so the result is the same on every machine. Shared by `connor check` and the
    /// chart so both see the same components.
    pub fn walk_folders(workspace_root: &Path) -> Result<Vec<String>, BackendError> {
        let walker = ignore::WalkBuilder::new(workspace_root)
            .hidden(true)
            .parents(false)
            .git_global(false)
            .require_git(false)
            .filter_entry(|entry| {
                let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                !(is_dir
                    && entry.depth() > 0
                    && SKIPPED_DIRS.iter().any(|d| entry.file_name() == *d))
            })
            .build();
        let mut folders = Vec::new();
        for entry in walker {
            let entry = entry.map_err(|err| BackendError::Walk {
                path: workspace_root.display().to_string(),
                reason: err.to_string(),
            })?;
            if !entry.file_type().is_some_and(|t| t.is_dir()) {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(workspace_root)
                .unwrap_or(entry.path());
            folders.push(Self::normalize_rel_folder(
                &rel.to_string_lossy().replace('\\', "/"),
            ));
        }
        folders.sort();
        Ok(folders)
    }

    /// Folders from the repo root down to `scope_folder`: `["."]`, `[".", "a", "a/b"]`.
    #[must_use]
    pub fn folder_chain(scope_folder: &str) -> Vec<String> {
        let normalized = Self::normalize_rel_folder(scope_folder);
        let mut folders = vec![".".to_string()];
        if normalized != "." {
            let mut acc = String::new();
            for segment in normalized.split('/') {
                acc = if acc.is_empty() {
                    segment.to_string()
                } else {
                    format!("{acc}/{segment}")
                };
                folders.push(acc.clone());
            }
        }
        folders
    }

    #[must_use]
    pub fn sha256_hex(content: &str) -> String {
        let digest = Sha256::digest(content.as_bytes());
        let mut out = String::with_capacity(64);
        for byte in digest {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{byte:02x}"));
        }
        out
    }

    /// Reads and parses `<folder>/.connor.jsonc` as JSONC.
    pub fn read_connor_meta(
        workspace_root: &Path,
        folder: &str,
    ) -> Result<Option<ConnorFolderMeta>, BackendError> {
        let normalized = Self::normalize_rel_folder(folder);
        let dir = if normalized == "." {
            workspace_root.to_path_buf()
        } else {
            workspace_root.join(&normalized)
        };
        let path = dir.join(META_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(&path).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let value =
            jsonc_parser::parse_to_serde_value(&raw, &Default::default()).map_err(|err| {
                BackendError::Jsonc {
                    path: path.display().to_string(),
                    reason: err.to_string(),
                }
            })?;
        let Some(mut value) = value else {
            return Ok(Some(ConnorFolderMeta::default()));
        };
        // `mcp.passKeys` is a user-level setting, not a server; a repo file's is ignored
        // (`LayeredSettings::mcp_pass_keys` warns about it).
        if let Some(mcp) = value.get_mut("mcp").and_then(|m| m.as_object_mut()) {
            mcp.remove("passKeys");
        }
        let parsed: ConnorFolderMeta =
            serde_json::from_value(value).map_err(|err| BackendError::Jsonc {
                path: path.display().to_string(),
                reason: err.to_string(),
            })?;
        Ok(Some(parsed))
    }

    /// Writes `<folder>/.connor.jsonc` with a JSONC header comment. Reached through
    /// `ConnorMetaLock`, so the read before it and this write are one step.
    fn save_connor_meta(input: &SaveConnorMetaInput<'_>) -> Result<(), BackendError> {
        let SaveConnorMetaInput {
            workspace_root,
            folder,
            meta,
        } = *input;
        let normalized = Self::normalize_rel_folder(folder);
        let dir = if normalized == "." {
            workspace_root.to_path_buf()
        } else {
            workspace_root.join(&normalized)
        };
        let path = dir.join(META_FILE);
        let jsonc_error = |reason: String| BackendError::Jsonc {
            path: path.display().to_string(),
            reason,
        };
        // Edit an existing file in place: comments, layout, key order and keys Connor
        // does not know survive.
        let jsonc = if let Ok(raw) = std::fs::read_to_string(&path) {
            Self::edit_meta(&raw, meta).map_err(jsonc_error)?
        } else {
            let pretty =
                serde_json::to_string_pretty(meta).map_err(|err| jsonc_error(err.to_string()))?;
            format!("// Connor component metadata for folder '{normalized}' (JSONC)\n{pretty}\n")
        };
        AtomicFile::write(&path, jsonc.as_bytes()).map_err(|source| BackendError::Io {
            path: path.display().to_string(),
            source,
        })
    }

    /// The first review field (`status`, `factsHash`, `facts`) that differs between the
    /// `.connor.jsonc` texts `old` (`None`: no file yet) and `new`. Only the owner may
    /// change them. A missing `status` is `draft`. `None` when `new` does not parse.
    pub fn review_field_changed(old: Option<&str>, new: &str) -> Option<&'static str> {
        use serde_json::Value;
        let parse = |text: &str| {
            jsonc_parser::parse_to_serde_value(text, &Default::default())
                .ok()
                .map(|v| v.unwrap_or(Value::Null))
        };
        let new = parse(new)?;
        let old = old.and_then(parse).unwrap_or(Value::Null);
        let field = |value: &Value, key: &str| match (key, value.get(key)) {
            ("status", None | Some(Value::Null)) => Value::String("draft".to_string()),
            (_, Some(v)) => v.clone(),
            (_, None) => Value::Null,
        };
        ["status", "factsHash", "facts"]
            .into_iter()
            .find(|key| field(&old, key) != field(&new, key))
    }

    /// `.connor.jsonc` text `raw` without `keys`; comments and layout of the rest are kept.
    pub fn remove_meta_keys(raw: &str, keys: &[&str]) -> Result<String, String> {
        let root = jsonc_parser::cst::CstRootNode::parse(raw, &Default::default())
            .map_err(|err| err.to_string())?;
        let object = root
            .object_value()
            .ok_or_else(|| format!("`{META_FILE}` is not a JSON object"))?;
        for key in keys {
            if let Some(prop) = object.get(key) {
                prop.remove();
            }
        }
        Ok(root.to_string())
    }

    /// `raw` with the fields of `meta` written into it. Unchanged fields keep their text;
    /// changed fields are replaced; empty ones (null, `[]`, `{}`) are removed; keys that
    /// `ConnorFolderMeta` does not know are left alone.
    fn edit_meta(raw: &str, meta: &ConnorFolderMeta) -> Result<String, String> {
        use jsonc_parser::cst::{CstInputValue, CstRootNode};
        use serde_json::Value;

        fn input(value: &Value) -> CstInputValue {
            match value {
                Value::Null => CstInputValue::Null,
                Value::Bool(b) => CstInputValue::Bool(*b),
                Value::Number(n) => CstInputValue::Number(n.to_string()),
                Value::String(s) => CstInputValue::String(s.clone()),
                Value::Array(items) => CstInputValue::Array(items.iter().map(input).collect()),
                Value::Object(map) => {
                    CstInputValue::Object(map.iter().map(|(k, v)| (k.clone(), input(v))).collect())
                }
            }
        }
        let empty = |v: &Value| match v {
            Value::Null => true,
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
        let old = jsonc_parser::parse_to_serde_value(raw, &Default::default())
            .map_err(|err| err.to_string())?
            .unwrap_or(Value::Null);
        let Value::Object(old_keys) = &old else {
            return Err(format!("`{META_FILE}` is not a JSON object"));
        };
        let Value::Object(new) = serde_json::to_value(meta).map_err(|err| err.to_string())? else {
            return Err("metadata did not serialize to an object".to_string());
        };
        let root = CstRootNode::parse(raw, &Default::default()).map_err(|err| err.to_string())?;
        let object = root
            .object_value()
            .ok_or_else(|| format!("`{META_FILE}` is not a JSON object"))?;
        for (key, value) in &new {
            if old_keys.get(key) == Some(value) {
                continue;
            }
            match (object.get(key), empty(value)) {
                (Some(prop), true) => prop.remove(),
                (Some(prop), false) => prop.set_value(input(value)),
                (None, true) => {}
                (None, false) => {
                    object.append(key, input(value));
                }
            }
        }
        // Known keys the new metadata omits (skipped when empty) are removed too.
        let known: Vec<String> = serde_json::from_value::<ConnorFolderMeta>(old.clone())
            .ok()
            .and_then(|m| serde_json::to_value(m).ok())
            .and_then(|v| v.as_object().map(|o| o.keys().cloned().collect()))
            .unwrap_or_default();
        for key in known.iter().filter(|k| !new.contains_key(*k)) {
            if let Some(prop) = object.get(key) {
                prop.remove();
            }
        }
        Ok(root.to_string())
    }

    /// Repo-relative form of `candidate` with `.` and `..` resolved lexically. A path
    /// that leaves the workspace starts with `..`, so the gate asks for approval.
    fn to_workspace_relative(workspace_root: &Path, candidate: &str) -> String {
        let path = Path::new(candidate);
        let rel = if path.is_absolute() {
            match path.strip_prefix(workspace_root) {
                Ok(stripped) => stripped.to_string_lossy().to_string(),
                Err(_) => return format!("..{}", path.display()),
            }
        } else {
            candidate.to_string()
        };
        let mut parts: Vec<&str> = Vec::new();
        for part in rel.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.pop().is_none() {
                        return format!("../{rel}");
                    }
                }
                part => parts.push(part),
            }
        }
        Self::normalize_rel_folder(&parts.join("/"))
    }
}

struct AstScanTarget<'a> {
    dir: &'a Path,
    folder: &'a str,
    name_to_folder: &'a BTreeMap<String, String>,
}

pub struct GraphScanHelpers;

impl GraphScanHelpers {
    /// Scans `workspace_root` deterministically to build the component graph from component
    /// folders, `tree-sitter` (Rust + TS), and `petgraph`.
    pub fn scan_workspace(workspace_root: &Path) -> Result<RepoGraphSnapshot, BackendError> {
        // Same rule as `connor check`: a component is a folder with a `.connor.jsonc` file.
        // The root is always shown so every other node has a parent.
        let mut folders: BTreeSet<String> = ScopeHelpers::walk_folders(workspace_root)?
            .into_iter()
            .filter(|folder| workspace_root.join(folder).join(META_FILE).is_file())
            .collect();
        folders.insert(".".to_string());

        let folder_list: Vec<String> = folders.into_iter().collect();
        let mut graph = DiGraph::<String, FlowEdge>::new();
        let mut node_indices: BTreeMap<String, NodeIndex> = BTreeMap::new();
        for folder in &folder_list {
            let idx = graph.add_node(folder.clone());
            node_indices.insert(folder.clone(), idx);
        }

        let mut nodes = Vec::with_capacity(folder_list.len());
        let mut edges = Vec::new();

        for folder in &folder_list {
            let dir = if folder == "." {
                workspace_root.to_path_buf()
            } else {
                workspace_root.join(folder)
            };
            let has_agents_md = dir.join("AGENTS.md").exists();
            let has_connor_file = dir.join(META_FILE).exists();
            let meta = ScopeHelpers::read_connor_meta(workspace_root, folder)?.unwrap_or_default();
            let parent = Self::find_parent_component(folder, &folder_list);

            if let Some(parent_folder) = &parent {
                edges.push(FlowEdge {
                    from: Self::slug_for(parent_folder),
                    to: Self::slug_for(folder),
                    kind: "contains".to_string(),
                    label: Some("contains".to_string()),
                    evidence: None,
                    inferred: false,
                    data_type: None,
                    marks: Default::default(),
                });
            }

            let default_summary = Self::derive_folder_summary(&dir, folder, has_agents_md);
            let title = meta.title.unwrap_or(default_summary.0);
            let one_liner = meta.one_liner.unwrap_or(default_summary.1);
            let paragraph = meta.paragraph.unwrap_or(default_summary.2);
            let spec = if meta.spec.is_empty() {
                default_summary.3
            } else {
                meta.spec
            };

            for inferred in &meta.inferred_edges {
                if !inferred.evidence.trim().is_empty() {
                    edges.push(FlowEdge {
                        from: Self::slug_for(folder),
                        to: Self::slug_for(&inferred.to),
                        // Unapproved model proposals are drawn but marked for review.
                        kind: if inferred.approved {
                            "data-flow"
                        } else {
                            "proposed"
                        }
                        .to_string(),
                        label: Some(inferred.label.clone()),
                        evidence: Some(inferred.evidence.clone()),
                        // Approved or not, a model edge is not resolved from code:
                        // `connor check` does not count it, so the chart draws it faint.
                        inferred: true,
                        data_type: inferred.data_type.clone(),
                        marks: Default::default(),
                    });
                }
            }

            nodes.push(FlowNode {
                id: Self::slug_for(folder),
                slug: Self::slug_for(folder),
                folder: folder.clone(),
                parent: parent.as_deref().map(Self::slug_for),
                title,
                one_liner,
                paragraph,
                spec,
                has_agents_md,
                has_connor_file,
                status: meta.status.unwrap_or_default(),
                freshness: Freshness::default(),
                x: 0.0,
                y: 0.0,
                kind: "folder".to_string(),
                line: None,
                language: None,
                child_count: 0,
                loc: 0,
                signature: None,
                entry: false,
                role: Some(Self::role_for(workspace_root, folder).to_string()),
            });
        }

        let static_edges = Self::scan_static_edges(workspace_root, &folder_list);
        for edge in static_edges {
            if let (Some(&from_idx), Some(&to_idx)) =
                (node_indices.get(&edge.from), node_indices.get(&edge.to))
            {
                graph.add_edge(from_idx, to_idx, edge.clone());
            }
            edges.push(edge);
        }

        Self::assign_layout(&mut nodes);

        Ok(RepoGraphSnapshot {
            workspace_root: workspace_root.display().to_string(),
            nodes,
            edges,
        })
    }

    /// Deterministic role of a component folder, from the files it holds.
    fn role_for(workspace_root: &Path, folder: &str) -> &'static str {
        let dir = workspace_root.join(folder);
        let cargo = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
        if folder == "." {
            "root"
        } else if cargo.contains("[package]") {
            "rust-crate"
        } else if dir.join("package.json").is_file() {
            "ts-package"
        } else if dir.join("mod.rs").is_file() || dir.join("lib.rs").is_file() {
            "rust-module"
        } else {
            "folder"
        }
    }

    fn find_parent_component(folder: &str, all_folders: &[String]) -> Option<String> {
        if folder == "." {
            return None;
        }
        let mut best: Option<&str> = Some(".");
        for candidate in all_folders {
            if candidate == folder || candidate == "." {
                continue;
            }
            let prefix = format!("{candidate}/");
            if folder.starts_with(&prefix) {
                match best {
                    Some(prev) if candidate.len() > prev.len() => best = Some(candidate),
                    None => best = Some(candidate),
                    _ => {}
                }
            }
        }
        best.map(str::to_string)
    }

    #[must_use]
    pub fn slug_for(folder: &str) -> String {
        let normalized = ScopeHelpers::normalize_rel_folder(folder);
        if normalized == "." {
            "root".to_string()
        } else {
            normalized.replace('/', "__")
        }
    }

    fn derive_folder_summary(
        dir: &Path,
        folder: &str,
        has_agents_md: bool,
    ) -> (String, String, String, Vec<String>) {
        let title = if folder == "." {
            "Workspace Root".to_string()
        } else {
            folder.rsplit('/').next().unwrap_or(folder).to_string()
        };

        if has_agents_md && let Ok(md) = std::fs::read_to_string(dir.join("AGENTS.md")) {
            let first_line = md
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with('#'))
                .unwrap_or("Scoped folder governed by AGENTS.md.")
                .to_string();
            return (
                title,
                first_line.clone(),
                format!(
                    "Component folder '{folder}' with active AGENTS.md scope rules. {first_line}"
                ),
                vec![
                    format!("Scope folder: {folder}"),
                    "AGENTS.md rules re-injected into system prompt on every turn".to_string(),
                ],
            );
        }

        if let Ok(cargo) = std::fs::read_to_string(dir.join("Cargo.toml")) {
            let desc = Self::extract_toml_field(&cargo, "description")
                .unwrap_or_else(|| format!("Rust crate in {folder}"));
            return (
                title,
                desc.clone(),
                format!("Rust component at '{folder}'. {desc}"),
                vec![
                    format!("Folder scope: {folder}"),
                    "Enforces rust.md pedantic clippy & input-struct policies".to_string(),
                ],
            );
        }

        (
            title,
            format!("Scoped module at '{folder}'"),
            format!("Component scope '{folder}'. Click to open a scoped chat or inspect files."),
            vec![format!("Scope boundary: {folder}")],
        )
    }

    fn extract_toml_field(toml_text: &str, key: &str) -> Option<String> {
        for line in toml_text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix(key) {
                let rest = rest.trim();
                if let Some(val) = rest.strip_prefix('=') {
                    return Some(val.trim().trim_matches('"').to_string());
                }
            }
        }
        None
    }

    fn scan_static_edges(workspace_root: &Path, folders: &[String]) -> Vec<FlowEdge> {
        let mut edges = Vec::new();
        let mut seen = BTreeSet::new();

        // Map crate/folder tail names to their folder slug
        let mut name_to_folder: BTreeMap<String, String> = BTreeMap::new();
        for folder in folders {
            if folder != "." {
                let tail = folder.rsplit('/').next().unwrap_or(folder);
                name_to_folder.insert(tail.to_string(), folder.clone());
                name_to_folder.insert(tail.replace('-', "_"), folder.clone());
            }
        }

        for folder in folders {
            if folder == "." {
                continue;
            }
            let dir = workspace_root.join(folder);
            // 1. Check Cargo.toml dependencies
            let cargo_path = dir.join("Cargo.toml");
            if let Ok(cargo_text) = std::fs::read_to_string(&cargo_path) {
                for (dep_name, target_folder) in &name_to_folder {
                    if target_folder != folder && cargo_text.contains(dep_name) {
                        let from_slug = Self::slug_for(folder);
                        let to_slug = Self::slug_for(target_folder);
                        if seen.insert((from_slug.clone(), to_slug.clone())) {
                            edges.push(FlowEdge {
                                from: from_slug,
                                to: to_slug,
                                kind: "dependency".to_string(),
                                label: Some(format!("uses {dep_name}")),
                                evidence: Some(format!("{folder}/Cargo.toml:1")),
                                inferred: false,
                                data_type: None,
                                marks: Default::default(),
                            });
                        }
                    }
                }
            }

            // 2. Tree-sitter static AST scan on Rust & TS files directly inside this component
            Self::scan_folder_ast_imports(
                &AstScanTarget {
                    dir: &dir,
                    folder,
                    name_to_folder: &name_to_folder,
                },
                &mut seen,
                &mut edges,
            );
        }

        edges
    }

    fn scan_folder_ast_imports(
        target: &AstScanTarget<'_>,
        seen: &mut BTreeSet<(String, String)>,
        edges: &mut Vec<FlowEdge>,
    ) {
        let AstScanTarget {
            dir,
            folder,
            name_to_folder,
        } = *target;
        let src_dir = if dir.join("src").is_dir() {
            dir.join("src")
        } else {
            dir.to_path_buf()
        };
        let Ok(entries) = std::fs::read_dir(&src_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");

            if ext == "rs" {
                for (symbol, line_no) in Self::parse_rust_use_declarations(&source) {
                    for (dep_key, target_folder) in name_to_folder {
                        if target_folder != folder && symbol.contains(dep_key) {
                            let from_slug = Self::slug_for(folder);
                            let to_slug = Self::slug_for(target_folder);
                            if seen.insert((from_slug.clone(), to_slug.clone())) {
                                let short_tail =
                                    target_folder.rsplit('/').next().unwrap_or(target_folder);
                                edges.push(FlowEdge {
                                    from: from_slug,
                                    to: to_slug,
                                    kind: "call-import".to_string(),
                                    label: Some(format!("imports {short_tail}")),
                                    evidence: Some(format!(
                                        "{folder}/{file_name}:{line_no} ({symbol})"
                                    )),
                                    inferred: false,
                                    data_type: None,
                                    marks: Default::default(),
                                });
                            }
                        }
                    }
                }
            } else if matches!(ext, "ts" | "tsx") {
                for (symbol, line_no) in Self::parse_ts_import_declarations(&source) {
                    for (dep_key, target_folder) in name_to_folder {
                        if target_folder != folder && symbol.contains(dep_key) {
                            let from_slug = Self::slug_for(folder);
                            let to_slug = Self::slug_for(target_folder);
                            if seen.insert((from_slug.clone(), to_slug.clone())) {
                                let short_tail =
                                    target_folder.rsplit('/').next().unwrap_or(target_folder);
                                edges.push(FlowEdge {
                                    from: from_slug,
                                    to: to_slug,
                                    kind: "call-import".to_string(),
                                    label: Some(format!("imports {short_tail}")),
                                    evidence: Some(format!(
                                        "{folder}/{file_name}:{line_no} ({symbol})"
                                    )),
                                    inferred: false,
                                    data_type: None,
                                    marks: Default::default(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    fn parse_rust_use_declarations(source: &str) -> Vec<(String, usize)> {
        let mut parser = tree_sitter::Parser::new();
        let language = tree_sitter_rust::LANGUAGE.into();
        if parser.set_language(&language).is_err() {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let mut results = Vec::new();
        let root = tree.root_node();
        let mut cursor = root.walk();
        for child in root.children(&mut cursor) {
            if child.kind() == "use_declaration"
                && let Ok(text) = child.utf8_text(source.as_bytes())
            {
                let line = child.start_position().row + 1;
                results.push((text.trim().to_string(), line));
            }
        }
        results
    }

    fn parse_ts_import_declarations(source: &str) -> Vec<(String, usize)> {
        let mut parser = tree_sitter::Parser::new();
        let language = tree_sitter_typescript::LANGUAGE_TSX.into();
        if parser.set_language(&language).is_err() {
            return Vec::new();
        }
        let Some(tree) = parser.parse(source, None) else {
            return Vec::new();
        };
        let mut results = Vec::new();
        let root = tree.root_node();
        let mut cursor = root.walk();
        for child in root.children(&mut cursor) {
            if child.kind() == "import_statement"
                && let Ok(text) = child.utf8_text(source.as_bytes())
            {
                let line = child.start_position().row + 1;
                results.push((text.trim().to_string(), line));
            }
        }
        results
    }

    pub fn assign_layout(nodes: &mut [FlowNode]) {
        let mut depth_buckets: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (idx, node) in nodes.iter().enumerate() {
            let depth = if node.folder == "." {
                0
            } else {
                node.folder.split('/').count()
            };
            depth_buckets.entry(depth).or_default().push(idx);
        }
        for (depth, indices) in depth_buckets {
            let count = indices.len();
            for (pos, node_idx) in indices.into_iter().enumerate() {
                let offset = (pos as f64) - ((count.saturating_sub(1) as f64) / 2.0);
                nodes[node_idx].x = 420.0 + offset * 300.0;
                nodes[node_idx].y = 60.0 + (depth as f64) * 195.0;
            }
        }
    }

    #[must_use]
    pub fn resolve_workspace_root() -> PathBuf {
        std::env::var("CONNOR_WORKSPACE")
            .ok()
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_sources_fall_back_and_append_overrides_and_connor_rules() {
        let dir = crate::scope::TestRepo::new("rules");
        let write = |p: &str, t: &str| {
            let path = dir.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, t).unwrap();
        };
        write("AGENTS.md", "root rules");
        write("CLAUDE.md", "ignored: AGENTS.md wins");
        write("AGENTS.override.md", "local override");
        write("a/CLAUDE.md", "claude rules for a");
        write(
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "a", "rules": ["Never touch b/", " Run tests "] }"#,
        );
        write("a/b/.cursor/rules/z.mdc", "cursor z");
        write("a/b/.cursor/rules/a.md", "cursor a");
        write("a/b/.cursor/rules/skip.txt", "not a rule file");
        write("c/.cursorrules", "legacy cursor");
        let labels = |scope: &str| -> Vec<String> {
            ScopeHelpers::collect_agents_chain(&dir, scope)
                .into_iter()
                .map(|(l, _, _)| l)
                .collect()
        };
        assert_eq!(
            labels("a/b"),
            [
                "AGENTS.md",
                "AGENTS.override.md",
                "a/CLAUDE.md",
                "a/.connor.jsonc rules",
                "a/b/.cursor/rules/a.md",
                "a/b/.cursor/rules/z.mdc"
            ]
        );
        assert_eq!(
            labels("c"),
            ["AGENTS.md", "AGENTS.override.md", "c/.cursorrules"]
        );
        let rules = ScopeHelpers::collect_agents_chain(&dir, "a")
            .into_iter()
            .find(|(l, _, _)| l == "a/.connor.jsonc rules")
            .unwrap()
            .1;
        assert_eq!(rules, "- Never touch b/\n- Run tests\n");
    }

    fn temp_root(tag: &str) -> crate::scope::TestRepo {
        crate::scope::TestRepo::new(&format!("scope-{tag}"))
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn model_edges_are_inferred_even_when_approved() {
        let root = temp_root("model-edges");
        write(&root, ".connor.jsonc", "{}");
        write(&root, "b/.connor.jsonc", "{}");
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "inferredEdges": [
                { "to": "b", "label": "serves", "dataType": null, "evidence": "a/x.rs:1", "approved": true },
                { "to": ".", "label": "maybe", "dataType": null, "evidence": "a/x.rs:2", "approved": false }
            ] }"#,
        );
        let graph = GraphScanHelpers::scan_workspace(&root).unwrap();
        let model: Vec<(&str, bool)> = graph
            .edges
            .iter()
            .filter(|e| e.kind != "contains")
            .map(|e| (e.kind.as_str(), e.inferred))
            .collect();
        assert_eq!(model, [("data-flow", true), ("proposed", true)]);
    }

    #[test]
    fn folders_normalize_and_chain_from_the_root() {
        for (raw, normalized) in [
            ("", "."),
            (".", "."),
            ("/", "."),
            (" a/b/ ", "a/b"),
            ("/a/", "a"),
        ] {
            assert_eq!(
                ScopeHelpers::normalize_rel_folder(raw),
                normalized,
                "{raw:?}"
            );
        }
        assert_eq!(ScopeHelpers::folder_chain("."), ["."]);
        assert_eq!(ScopeHelpers::folder_chain(""), ["."]);
        assert_eq!(
            ScopeHelpers::folder_chain("a/b/c/"),
            [".", "a", "a/b", "a/b/c"]
        );
    }

    #[test]
    fn walk_skips_ignored_hidden_and_build_folders() {
        let root = temp_root("walk");
        write(&root, ".gitignore", "ignored/\n");
        for file in [
            "a/b/x.rs",
            "c/y.rs",
            "ignored/z.rs",
            ".hidden/h.rs",
            "target/debug/t",
            "node_modules/pkg/index.js",
            "c/target/t",
            "c/node_modules/n.js",
        ] {
            write(&root, file, "");
        }
        assert_eq!(
            ScopeHelpers::walk_folders(&root).unwrap(),
            [".", "a", "a/b", "c"]
        );
    }

    #[test]
    fn connor_meta_reads_jsonc_and_saves_with_a_header() {
        let root = temp_root("meta");
        assert!(
            ScopeHelpers::read_connor_meta(&root, "a")
                .unwrap()
                .is_none()
        );

        write(
            &root,
            "a/.connor.jsonc",
            "// my note\n{\n  \"title\": \"A\", // trailing\n  \"declaredDeps\": [\"b\",],\n  \"custom\": 1\n}\n",
        );
        let meta = ScopeHelpers::read_connor_meta(&root, "/a/")
            .unwrap()
            .unwrap();
        assert_eq!(meta.title.as_deref(), Some("A"));
        assert_eq!(meta.declared_deps, ["b"]);

        ScopeHelpers::save_connor_meta(&SaveConnorMetaInput {
            workspace_root: &root,
            folder: "a",
            meta: &meta,
        })
        .unwrap();
        let saved = std::fs::read_to_string(root.join("a/.connor.jsonc")).unwrap();
        // An unchanged save keeps the file byte for byte (#213).
        assert_eq!(
            saved,
            "// my note\n{\n  \"title\": \"A\", // trailing\n  \"declaredDeps\": [\"b\",],\n  \"custom\": 1\n}\n"
        );
        // A changed save edits only what changed; comments and unknown keys stay.
        let mut changed = meta.clone();
        changed.one_liner = Some("Does a".to_string());
        changed.declared_deps.clear();
        changed.rules = vec!["Be careful.".to_string()];
        ScopeHelpers::save_connor_meta(&SaveConnorMetaInput {
            workspace_root: &root,
            folder: "a",
            meta: &changed,
        })
        .unwrap();
        let saved = std::fs::read_to_string(root.join("a/.connor.jsonc")).unwrap();
        for kept in [
            "// my note",
            "// trailing",
            "\"custom\": 1",
            "\"oneLiner\": \"Does a\"",
            "Be careful.",
        ] {
            assert!(saved.contains(kept), "{kept}: {saved}");
        }
        for absent in ["declaredDeps", "\"paragraph\"", "\"allow\"", "\"hooks\""] {
            assert!(!saved.contains(absent), "{absent}: {saved}");
        }
        let meta = changed;
        let again = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(&again).unwrap(),
            serde_json::to_value(&meta).unwrap()
        );
    }

    #[test]
    fn connor_meta_save_creates_folders_and_round_trips_every_field() {
        let root = temp_root("meta-full");
        let meta: ConnorFolderMeta = serde_json::from_value(serde_json::json!({
            "title": "Root",
            "oneLiner": "one",
            "paragraph": "para",
            "spec": ["s"],
            "status": "draft",
            "declaredDeps": ["x"],
            "inferredEdges": [{ "to": "x", "label": "l", "dataType": null, "evidence": "f.rs:1", "approved": true }],
            "allow": [{ "code": "C0004", "target": "x", "reason": "temporary" }],
            "prompt": { "systemPrefix": "sp", "userSuffix": "us" },
            "rules": ["r"],
            "hooks": [{ "event": "turn_end", "command": ["true"] }],
        }))
        .unwrap();
        ScopeHelpers::save_connor_meta(&SaveConnorMetaInput {
            workspace_root: &root,
            folder: "new/deep",
            meta: &meta,
        })
        .unwrap();
        let back = ScopeHelpers::read_connor_meta(&root, "new/deep")
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&meta).unwrap()
        );
    }

    #[test]
    fn connor_meta_status_is_typed() {
        let root = temp_root("meta-status");
        write(&root, "a/.connor.jsonc", r#"{ "status": "approved" }"#);
        let meta = ScopeHelpers::read_connor_meta(&root, "a").unwrap().unwrap();
        assert_eq!(meta.status, Some(ComponentStatus::Approved));
        write(&root, "b/.connor.jsonc", r#"{ "status": "done" }"#);
        let err = ScopeHelpers::read_connor_meta(&root, "b").unwrap_err();
        assert!(err.to_string().contains("draft"), "{err}");
        write(&root, "c/.connor.jsonc", "{}");
        let meta = ScopeHelpers::read_connor_meta(&root, "c").unwrap().unwrap();
        assert_eq!(meta.status, None, "an absent status stays absent on disk");
    }

    #[test]
    fn connor_meta_reports_bad_files() {
        let root = temp_root("meta-bad");
        write(&root, ".connor.jsonc", "");
        let empty = ScopeHelpers::read_connor_meta(&root, ".").unwrap().unwrap();
        assert!(empty.title.is_none() && empty.spec.is_empty());
        write(&root, "a/.connor.jsonc", "{ \"title\": ");
        write(&root, "b/.connor.jsonc", "{ \"title\": 1 }");
        for folder in ["a", "b"] {
            let err = ScopeHelpers::read_connor_meta(&root, folder).unwrap_err();
            assert!(matches!(err, BackendError::Jsonc { .. }), "{folder}: {err}");
        }
    }

    #[test]
    fn prompt_wraps_merge_root_first_and_wrap_user_text() {
        let root = temp_root("prompt");
        write(
            &root,
            ".connor.jsonc",
            r#"{ "prompt": { "userPrefix": " root pre ", "systemSuffix": "root sys" } }"#,
        );
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "prompt": { "userPrefix": "a pre", "userSuffix": "  " } }"#,
        );
        write(
            &root,
            "a/b/.connor.jsonc",
            r#"{ "prompt": { "userSuffix": "b post" } }"#,
        );
        let wrap = PromptWrap::collect(&root, "a/b");
        assert_eq!(
            wrap,
            PromptWrap {
                system_prefix: String::new(),
                system_suffix: "root sys".to_string(),
                user_prefix: "root pre\n\na pre".to_string(),
                user_suffix: "b post".to_string(),
            }
        );
        assert_eq!(wrap.wrap_user("hi"), "root pre\n\na pre\n\nhi\n\nb post");
        assert_eq!(PromptWrap::default().wrap_user("hi"), "hi");
        assert!(PromptWrap::collect(&root, "c").user_suffix.is_empty());
    }

    #[test]
    fn write_gate_allows_in_scope_and_pauses_outside() {
        let root = PathBuf::from("/ws");
        let approved = BTreeSet::from(["b/ok.rs".to_string()]);
        let gate = |scope: &str, path: &str| {
            ScopeHelpers::check_write_gate(&WriteCheckInput {
                workspace_root: &root,
                active_scope_folder: scope,
                candidate_path: path,
                approved_once_paths: &approved,
            })
        };
        for (scope, path) in [
            ("a", "a/x.rs"),
            ("a/", "a"),
            ("a", "/ws/a/x.rs"),
            (".", "anything/x.rs"),
            ("a", "b/ok.rs"),
            ("a", "a/./sub/../x.rs"),
            ("a", "/ws/a/b/../x.rs"),
        ] {
            assert_eq!(
                gate(scope, path),
                WriteGateDecision::Allowed,
                "{scope} {path}"
            );
        }
        assert_eq!(
            gate("a", "ab/x.rs"),
            WriteGateDecision::RequiresApproval {
                target_path: "ab/x.rs".to_string(),
                active_scope: "a".to_string(),
                reason: "Write target is outside the active component scope folder.".to_string(),
            }
        );
        // `..` is resolved before the scope check (#212).
        for (scope, path, target) in [
            ("a", "a/../b/x.rs", "b/x.rs"),
            ("a", "a/../../a/x.rs", "../a/../../a/x.rs"),
        ] {
            let WriteGateDecision::RequiresApproval { target_path, .. } = gate(scope, path) else {
                panic!("{path} must need approval");
            };
            assert_eq!(target_path, target);
        }
        for path in [
            "../x.rs",
            "/elsewhere/x.rs",
            "a/../../x",
            "/ws/a/../../etc/x",
        ] {
            let WriteGateDecision::RequiresApproval { reason, .. } = gate(".", path) else {
                panic!("{path} must need approval");
            };
            assert_eq!(reason, "Path is outside the workspace root.");
        }
    }

    #[test]
    fn review_fields_are_compared_with_a_missing_status_as_draft() {
        let changed = ScopeHelpers::review_field_changed;
        assert_eq!(
            changed(None, r#"{ "title": "A", "status": "draft" }"#),
            None
        );
        assert_eq!(changed(None, r#"{ "status": "approved" }"#), Some("status"));
        let old = r#"{ "title": "A", "factsHash": "h", "facts": { "uses": ["b"] } }"#;
        assert_eq!(
            changed(
                Some(old),
                r#"{ "title": "B", "factsHash": "h", "facts": { "uses": ["b"] } }"#
            ),
            None
        );
        assert_eq!(
            changed(
                Some(old),
                r#"{ "factsHash": "h2", "facts": { "uses": ["b"] } }"#
            ),
            Some("factsHash")
        );
        assert_eq!(changed(Some(old), r#"{ "factsHash": "h" }"#), Some("facts"));
        assert_eq!(changed(Some(old), "{ not json"), None);
    }

    #[test]
    fn graph_scan_helpers_slug_and_parse_manifests() {
        assert_eq!(GraphScanHelpers::slug_for("."), "root");
        assert_eq!(GraphScanHelpers::slug_for("a/b/"), "a__b");
        let toml = "[package]\nname = \"x\"\ndescription = \"Does things\"\n";
        assert_eq!(
            GraphScanHelpers::extract_toml_field(toml, "description").as_deref(),
            Some("Does things")
        );
        assert_eq!(GraphScanHelpers::extract_toml_field(toml, "version"), None);
        let all = ["a".to_string(), "a/b".to_string(), "c".to_string()];
        assert_eq!(GraphScanHelpers::find_parent_component(".", &all), None);
        assert_eq!(
            GraphScanHelpers::find_parent_component("a/b/c", &all).as_deref(),
            Some("a/b")
        );
        assert_eq!(
            GraphScanHelpers::find_parent_component("c", &all).as_deref(),
            Some(".")
        );
    }
}
