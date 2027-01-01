//! Connor's scope check for the CLI agent's `session/request_permission` calls.
//!
//! Reads inside the repo and edits inside the thread's scope folder are allowed. An edit
//! outside the scope, an edit without a path, a command, a fetch and any other tool ask
//! the user. The user's command rules (#848) decide a plain command line first. A mode
//! switch is refused: the session stays in its pinned mode.

use std::path::{Component, Path, PathBuf};

use agent_client_protocol::schema::v1::ToolKind;
use serde::Serialize;
use serde_json::Value;

use crate::agent::{
    AgentEvent, AgentThread, Approval, CommandRules, HookHelpers, PermissionAnswer, PermissionAsk,
    RuleAction, RuleHit, ToolHelpers,
};
use crate::api::BASELINE_FILE;
use crate::check::EvidenceGuard;
use crate::scope::{HookEntry, META_FILE, ScopeHelpers, UserState};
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
    /// The changes the agent sent as diffs, in order.
    pub diffs: Vec<TextDiff>,
}

/// A text change the agent announced: a whole file, or only the part that changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TextDiff {
    pub path: PathBuf,
    /// `None`: `new` is the whole file.
    pub old: Option<String>,
    pub new: String,
}

impl TextDiff {
    /// `current` (`None`: no file) after `diffs`; `None` when a diff does not fit one place
    /// of the text, or there is no diff.
    fn apply<'a>(
        current: Option<&str>,
        diffs: impl IntoIterator<Item = &'a Self>,
    ) -> Option<String> {
        let mut text = current.map(str::to_string);
        let mut changed = false;
        for diff in diffs {
            changed = true;
            text = Some(match (&text, diff.old.as_deref()) {
                (_, None) | (None, Some("")) => diff.new.clone(),
                (Some(all), Some(old)) if all == old => diff.new.clone(),
                (Some(all), Some(old)) if !old.is_empty() && all.matches(old).count() == 1 => {
                    all.replacen(old, &diff.new, 1)
                }
                _ => return None,
            });
        }
        text.filter(|_| changed)
    }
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
    /// The request as one of Connor's approvals, so the TUI shows it with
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
    /// Asks in every mode (a rule file); else only in `ask`.
    Ask {
        reason: String,
        protected: bool,
    },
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
    /// Plan mode (`/plan`): reads, read-only commands and `propose_plan` run; every other
    /// request is refused without asking.
    plan: bool,
    /// `permissions: auto` (#848): a request that would ask the user runs, except an edit
    /// to the API snapshot and an `ask` rule.
    auto: bool,
    /// The thread's `permission_request` and `notification` hooks, and what they get on
    /// stdin; `None` = no hooks (a one-shot ask).
    hooks: Option<(Vec<HookEntry>, Value)>,
    /// The user's command rules; `None` = read `~/.connor/permissions.jsonc` at each request.
    rules: Option<CommandRules>,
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
            plan: false,
            auto: false,
            hooks: None,
            rules: None,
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

    /// The scope with plan mode on or off (the thread's `/plan`).
    #[must_use]
    pub fn in_plan_mode(mut self, on: bool) -> Self {
        self.plan = on;
        self
    }

    /// The scope with `permissions: auto` on or off.
    #[must_use]
    pub fn auto_allow(mut self, on: bool) -> Self {
        self.auto = on;
        self
    }

    /// The scope with the hooks of `thread`: they run before a request reaches the user.
    #[must_use]
    pub fn with_hooks(mut self, thread: &AgentThread) -> Self {
        // `connor` shows unreadable hook files in `/hooks`.
        let (hooks, _) = HookHelpers::collect(&self.root, &thread.scope);
        let payload = HookHelpers::payload(&self.root, thread, Value::Null);
        self.hooks = Some((hooks, payload));
        self
    }

    /// What the `permission_request` hooks say about a request. They can allow what
    /// `permissions: auto` would.
    pub(super) async fn ask_hooks(
        &self,
        ask: &CliAsk,
        info: &ToolInfo,
    ) -> (PermissionAnswer, Vec<AgentEvent>) {
        let Some((hooks, payload)) = &self.hooks else {
            return (PermissionAnswer::Ask, Vec::new());
        };
        let approval = ask.approval();
        let name = match &approval {
            Approval::Write { .. } => "write_file",
            Approval::Command { .. } => "run_command",
            _ => "cli",
        };
        let mut payload = payload.clone();
        if let Some(map) = payload.as_object_mut() {
            let tool = serde_json::json!({ "id": ask.tool_call_id, "name": name, "input": ask });
            map.insert("tool".to_string(), tool);
        }
        let auto = self.clone().auto_allow(true);
        HookHelpers::permission(PermissionAsk {
            workspace_root: &self.root,
            hooks,
            tool: name,
            payload,
            approval: &approval,
            can_allow: auto.judge(&ask.tool_call_id, info) == Verdict::Allow,
        })
        .await
    }

    /// Tells the `notification` hooks that the user is asked.
    pub(super) fn notify(&self, ask: &CliAsk) {
        if let Some((hooks, payload)) = &self.hooks {
            HookHelpers::notify(&self.root, hooks, (payload.clone(), &ask.approval()));
        }
    }

    /// The scope with fixed command rules instead of the user's file.
    #[must_use]
    pub fn with_rules(mut self, rules: CommandRules) -> Self {
        self.rules = Some(rules);
        self
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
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
        if self.plan
            && let Some(verdict) = Self::plan_verdict(kind, info)
        {
            return verdict;
        }
        let paths: Vec<PathBuf> = info.paths.iter().map(|p| self.absolute(p)).collect();
        let inside = |dir: &Path| paths.iter().all(|p| p.starts_with(dir));
        // An edit Connor's write rules guard, and a command an `ask` rule matches, ask in
        // every permission mode.
        let mut protected = false;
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
                        Guarded::Ask {
                            reason,
                            protected: always,
                        } => {
                            protected = always;
                            reason
                        }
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
            ToolKind::Execute => match self.command_rule(info) {
                Some(RuleHit {
                    action: RuleAction::Allow,
                    ..
                }) => return Verdict::Allow,
                Some(RuleHit {
                    action: RuleAction::Deny,
                    prefix,
                }) => return Verdict::Deny(CommandRules::denial(&prefix)),
                Some(RuleHit { prefix, .. }) => {
                    protected = true;
                    format!("runs a command; your rule `{prefix}` asks")
                }
                None => "runs a command".to_string(),
            },
            ToolKind::Fetch => "fetches from the network".to_string(),
            // Connor's own state and lead tools are checked by their implementation.
            _ if Self::connor_state_tool(info) || Self::lead_tool(info) => return Verdict::Allow,
            _ => "a tool Connor cannot check".to_string(),
        };
        if self.auto && !protected {
            return Verdict::Allow;
        }
        Verdict::Ask(CliAsk {
            tool_call_id: id.to_string(),
            kind: Self::kind_name(kind).to_string(),
            title: info.title.clone(),
            paths: paths.iter().map(|p| self.shown(p)).collect(),
            command: Self::command_of(info),
            reason,
        })
    }

    /// The user's rule for a command request (#848).
    fn command_rule(&self, info: &ToolInfo) -> Option<RuleHit> {
        let line = Self::command_of(info)?;
        match &self.rules {
            Some(rules) => rules.decide_line(&line),
            None => CommandRules::current().decide_line(&line),
        }
    }

    /// `true` for a call to Connor's `propose_plan` or `todo` tool (the turn's MCP server):
    /// the title is the tool with Connor's server name (see [`Self::names_tool`]).
    fn connor_state_tool(info: &ToolInfo) -> bool {
        Self::names_tool(info, &["propose_plan", "todo"])
    }

    /// `true` for a call to one of Connor's lead tools (`list_threads`, `spawn_thread`, …):
    /// plan restrictions on them are enforced in `LeadCall`.
    fn lead_tool(info: &ToolInfo) -> bool {
        Self::names_tool(
            info,
            &[
                "spawn_thread",
                "list_threads",
                "read_thread",
                "wait_threads",
                "prompt_thread",
                "thread_options",
                "stop_thread",
            ],
        )
    }

    fn names_tool(info: &ToolInfo, names: &[&str]) -> bool {
        // The whole title in a form an adapter writes for Connor's server, so a tool of
        // the same name on another server does not pass.
        let title = info.title.trim();
        ["mcp__connor__", "mcp.connor.", "connor: ", "connor_"]
            .iter()
            .filter_map(|server| title.strip_prefix(server))
            .any(|tool| names.contains(&tool))
    }

    /// The command line of a tool call, when the agent sent one.
    pub(super) fn command_of(info: &ToolInfo) -> Option<String> {
        info.raw_input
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
            })
    }

    /// Plan mode's verdict, or `None` for a request the usual rules judge (reads, a mode
    /// switch). A read-only command and Connor's `propose_plan` tool run; an edit, any
    /// other command, a fetch and any other tool are refused without asking.
    fn plan_verdict(kind: ToolKind, info: &ToolInfo) -> Option<Verdict> {
        let refused = |what: &str| {
            Some(Verdict::Deny(format!(
                "plan mode is on: {what} does not run. Read and search, then call `propose_plan`; the user turns plan mode off to let you change files"
            )))
        };
        match kind {
            ToolKind::Read | ToolKind::Search | ToolKind::Think | ToolKind::SwitchMode => None,
            ToolKind::Execute => match Self::command_of(info) {
                Some(command) if ToolHelpers::plan_allows_line(&command) => Some(Verdict::Allow),
                _ => refused(
                    "a command that is not a single read-only command (`rg`, `ls`, `git status|diff|log|show`)",
                ),
            },
            ToolKind::Edit | ToolKind::Delete | ToolKind::Move => refused("an edit"),
            ToolKind::Fetch => refused("a fetch"),
            _ if Self::connor_state_tool(info) || Self::lead_tool(info) => Some(Verdict::Allow),
            _ => refused("this tool"),
        }
    }

    /// The strictest rule of Connor's own write tool for any of `paths`: a refusal, then an
    /// approval `auto` does not give, then any other approval.
    fn guarded(&self, paths: &[PathBuf], info: &ToolInfo) -> Option<Guarded> {
        let mut found = None;
        for path in paths {
            let guarded = self.guarded_path(path, info);
            match (&found, &guarded) {
                (_, Some(Guarded::Refuse(_))) => return guarded,
                (None, _)
                | (
                    Some(Guarded::Ask {
                        protected: false, ..
                    }),
                    Some(Guarded::Ask {
                        protected: true, ..
                    }),
                ) => found = guarded,
                _ => {}
            }
        }
        found
    }

    /// The rules Connor's own write tool applies inside the scope too. In `auto`,
    /// `connor-api.json` and the local settings file still need approval, and component
    /// specs do not. An agent never changes the owner's review fields, and a change to a test
    /// behind a `holds` statement asks (checked when the agent sent the new text as a diff; in
    /// `auto` it runs). The session data in the home folder is never edited. The case of a
    /// protected name does not count: on a disk that ignores case it is the same file.
    fn guarded_path(&self, path: &Path, info: &ToolInfo) -> Option<Guarded> {
        if UserState::holds(&self.root, path) {
            return Some(Guarded::Refuse(
                "writes to Connor's session data are not allowed".to_string(),
            ));
        }
        // `absolute` resolves links, so one that is left has no target to check.
        if path.ancestors().any(Path::is_symlink) {
            return Some(Guarded::Refuse(format!(
                "`{}` goes through a link that does not resolve",
                self.shown(path)
            )));
        }
        // Outside the repo too: a worktree's Git folder is in the main checkout.
        let inner = path.strip_prefix(&self.root).unwrap_or(path);
        if let Some(folder) = ToolHelpers::protected_dir(inner) {
            return Some(Guarded::Refuse(format!(
                "writes to `{folder}/` are not allowed"
            )));
        }
        if ToolHelpers::local_settings(path) {
            return Some(Guarded::Ask {
                reason: format!(
                    "`{}` holds your settings and worktree scripts (they run unsandboxed); changes need approval",
                    self.shown(path)
                ),
                protected: true,
            });
        }
        let Ok(rel) = path.strip_prefix(&self.root) else {
            return None;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let diffs = || info.diffs.iter().filter(|d| self.absolute(&d.path) == path);
        let old = std::fs::read_to_string(path).ok();
        let new = TextDiff::apply(old.as_deref(), diffs());
        if name.eq_ignore_ascii_case(META_FILE) {
            if let Some(field) = new
                .as_deref()
                .and_then(|new| ScopeHelpers::review_field_changed(old.as_deref(), new))
            {
                return Some(Guarded::Refuse(format!(
                    "agents cannot change `{field}` in `{META_FILE}`: only the owner approves a component"
                )));
            }
            let why = match &new {
                _ if matches!(info.kind, Some(ToolKind::Delete | ToolKind::Move)) => {
                    Some("defines the component, and this removes or moves it".to_string())
                }
                Some(new) => ScopeHelpers::meta_needs_user(old.as_deref(), new),
                None => Some("defines the component, and the agent did not send a change that Connor can check".to_string()),
            };
            if let Some(why) = why {
                return Some(Guarded::Ask {
                    reason: format!("`{}` {why}", self.shown(path)),
                    protected: true,
                });
            }
        }
        if name.eq_ignore_ascii_case(META_FILE) || name.eq_ignore_ascii_case(SPEC_FILE) {
            if self.auto {
                return None;
            }
            return Some(Guarded::Ask {
                reason: format!("`{name}` defines the component; changes need approval"),
                protected: true,
            });
        }
        if rel.eq_ignore_ascii_case(BASELINE_FILE) {
            return Some(Guarded::Ask {
                reason: format!("`{rel}` is the approved public API; changes need approval"),
                protected: true,
            });
        }
        // A change that does not fit the file is judged as the whole new text.
        let new = new.or_else(|| diffs().next_back().map(|diff| diff.new.clone()));
        if let (Some(old), Some(new)) = (old.as_deref(), new.as_deref()) {
            let changed = EvidenceGuard::changed_statements(&self.root, &rel, old, new);
            if !changed.is_empty() {
                return Some(Guarded::Ask {
                    reason: format!(
                        "`{rel}` holds the test that proves {}; changes need approval",
                        changed
                            .iter()
                            .map(|s| format!("\"{s}\""))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    protected: false,
                });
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
        // A link with a missing target exists too; `guarded` refuses an edit through it.
        while existing.symlink_metadata().is_err() {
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
        // Connor's session data is refused, never asked.
        let log = UserState::dir(&root).join("threads/t.jsonl");
        assert!(matches!(judge(ToolKind::Edit, &[log]), Verdict::Deny(_)));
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
        meta.diffs = vec![whole(
            root.join("a/.connor.jsonc"),
            "{ \"status\": \"approved\" }",
        )];
        assert!(matches!(scope.judge("c2", &meta), Verdict::Deny(_)));
    }

    #[test]
    fn plan_mode_runs_reads_and_read_only_commands_and_refuses_the_rest_without_asking() {
        let (repo, scope) = scope();
        let scope = scope.in_plan_mode(true);
        let root = repo.canonicalize().unwrap();
        let inside = root.join("a/f.txt");
        let command = |line: &str| ToolInfo {
            raw_input: Some(json!({ "command": line })),
            ..info(ToolKind::Execute, &[])
        };
        // Reads follow the usual rules; an edit inside the scope is refused, not asked.
        for kind in [ToolKind::Read, ToolKind::Search, ToolKind::Think] {
            let verdict = scope.judge("c1", &info(kind, std::slice::from_ref(&inside)));
            assert_eq!(verdict, Verdict::Allow, "{kind:?}");
        }
        for kind in [
            ToolKind::Edit,
            ToolKind::Delete,
            ToolKind::Move,
            ToolKind::Fetch,
            ToolKind::Other,
        ] {
            let verdict = scope.judge("c1", &info(kind, std::slice::from_ref(&inside)));
            assert!(
                matches!(&verdict, Verdict::Deny(why) if why.contains("plan mode is on")),
                "{kind:?}: {verdict:?}"
            );
        }
        // One read-only command runs; a shell operator, or any other command, does not.
        for line in ["rg -n foo apps", "git status", "ls -la"] {
            assert_eq!(scope.judge("c1", &command(line)), Verdict::Allow, "{line}");
        }
        for line in [
            "rg foo; rm -rf a",
            "git status && touch x",
            "ls > out.txt",
            "rg $(cat secret)",
            "grep -rn foo .",
            "cargo test",
        ] {
            let verdict = scope.judge("c1", &command(line));
            assert!(matches!(verdict, Verdict::Deny(_)), "{line}: {verdict:?}");
        }
        // Connor's own plan and todo tools run; a tool that only contains the word does not.
        for title in [
            "mcp__connor__propose_plan",
            "mcp__connor__todo",
            "connor: todo",
        ] {
            let own = ToolInfo {
                title: title.to_string(),
                ..info(ToolKind::Other, &[])
            };
            assert_eq!(scope.judge("c1", &own), Verdict::Allow, "{title}");
        }
        // Nor does a tool of the same name on another server.
        for title in [
            "mcp__notes__todolist_push",
            "mcp__notes__todo",
            "mcp__notes__spawn_thread",
            "mcp__notes__connor_todo",
            "notes: todo",
            "todo",
        ] {
            let other = ToolInfo {
                title: title.to_string(),
                ..info(ToolKind::Other, &[])
            };
            let verdict = scope.judge("c1", &other);
            assert!(matches!(verdict, Verdict::Deny(_)), "{title}: {verdict:?}");
        }
        // Plan mode off: the same edit inside the scope passes again.
        let off = scope.in_plan_mode(false);
        assert_eq!(
            off.judge("c1", &info(ToolKind::Edit, std::slice::from_ref(&inside))),
            Verdict::Allow
        );
    }

    #[test]
    fn auto_permissions_allow_specs_but_keep_the_api_baseline_and_plan_mode_guarded() {
        let (repo, scope) = scope();
        let scope = scope.auto_allow(true);
        let root = repo.canonicalize().unwrap();
        std::fs::write(root.join("a/.connor.md"), "x").unwrap();
        for (kind, path) in [
            (ToolKind::Execute, root.join("a/f.txt")),
            (ToolKind::Fetch, root.join("a/f.txt")),
            (ToolKind::Other, root.join("a/f.txt")),
            (ToolKind::Edit, root.join("b/f.txt")),
            (ToolKind::Edit, root.join("a/.connor.md")),
        ] {
            let verdict = scope.judge("c1", &info(kind, std::slice::from_ref(&path)));
            assert_eq!(verdict, Verdict::Allow, "{kind:?}");
        }
        let paths = [root.join("a/.connor.md"), root.join("connor-api.json")];
        let spec = scope.judge("c1", &info(ToolKind::Edit, &paths));
        assert!(matches!(spec, Verdict::Ask(_)), "{spec:?}");
        let switch = scope.judge("c1", &info(ToolKind::SwitchMode, &[]));
        assert!(matches!(switch, Verdict::Deny(_)), "{switch:?}");
        // Plan mode wins over `auto`.
        let planned = scope.in_plan_mode(true);
        let edit = planned.judge("c1", &info(ToolKind::Edit, &[root.join("b/f.txt")]));
        assert!(matches!(edit, Verdict::Deny(_)), "{edit:?}");
    }

    #[test]
    fn edits_of_git_connor_state_and_local_settings_are_guarded_in_every_mode() {
        let (repo, _) = scope();
        let root = repo.canonicalize().unwrap();
        for auto in [false, true] {
            let scope = CliScope::new(&root, ".").unwrap().auto_allow(auto);
            let judge = |path: PathBuf| scope.judge("c1", &info(ToolKind::Edit, &[path]));
            for path in [
                root.join(".git/hooks/pre-push"),
                root.join(".connor-state/threads/t.lock"),
                root.join(".connor-cache/evidence/key"),
                // The main checkout of a worktree.
                PathBuf::from("/elsewhere/.git/config"),
            ] {
                let verdict = judge(path.clone());
                assert!(matches!(verdict, Verdict::Deny(_)), "{path:?}: {verdict:?}");
            }
            let local = judge(root.join(".connor/settings.local.jsonc"));
            assert!(matches!(local, Verdict::Ask(_)), "{local:?}");
            #[cfg(unix)]
            {
                let link = root.join("a/link");
                let _ = std::os::unix::fs::symlink("/elsewhere/new.txt", &link);
                let verdict = judge(link);
                assert!(matches!(verdict, Verdict::Deny(_)), "{verdict:?}");
            }
        }
    }

    /// A diff that gives the whole new file.
    fn whole(path: PathBuf, new: &str) -> TextDiff {
        TextDiff {
            path,
            old: None,
            new: new.to_string(),
        }
    }

    #[test]
    fn auto_allows_a_component_file_edit_only_when_connor_can_check_it() {
        let (repo, _) = scope();
        let root = repo.canonicalize().unwrap();
        let meta = root.join("a/.connor.jsonc");
        std::fs::write(&meta, r#"{ "title": "A", "status": "draft" }"#).unwrap();
        let scope = CliScope::new(&root, ".").unwrap().auto_allow(true);
        let judge = |kind: ToolKind, diffs: &[(Option<&str>, &str)]| {
            let mut edit = info(kind, std::slice::from_ref(&meta));
            edit.diffs = diffs
                .iter()
                .map(|(old, new)| TextDiff {
                    path: meta.clone(),
                    old: old.map(str::to_string),
                    new: (*new).to_string(),
                })
                .collect();
            scope.judge("c1", &edit)
        };
        let asks = |verdict: &Verdict| matches!(verdict, Verdict::Ask(_));
        let refused = |verdict: &Verdict| matches!(verdict, Verdict::Deny(_));
        // The title alone: the whole file, or the part that changes.
        let title = r#"{ "title": "B", "status": "draft" }"#;
        assert_eq!(judge(ToolKind::Edit, &[(None, title)]), Verdict::Allow);
        let part = (Some(r#""title": "A""#), r#""title": "B""#);
        assert_eq!(judge(ToolKind::Edit, &[part]), Verdict::Allow);
        // The review fields, also in a second part or as a bare value.
        let approve = (Some(r#""draft""#), r#""approved""#);
        for diffs in [&[approve][..], &[part, approve]] {
            let verdict = judge(ToolKind::Edit, diffs);
            assert!(refused(&verdict), "{diffs:?}: {verdict:?}");
        }
        // What Connor runs outside the sandbox.
        let hooks = (
            Some(r#""title": "A""#),
            r#""hooks": [{ "event": "stop", "command": ["x"] }]"#,
        );
        let verdict = judge(ToolKind::Edit, &[hooks]);
        assert!(
            matches!(&verdict, Verdict::Ask(ask) if ask.reason.contains("`hooks`")),
            "{verdict:?}"
        );
        // No diff, one that fits no place, or a file that goes away.
        for (kind, diffs) in [
            (ToolKind::Edit, &[][..]),
            (ToolKind::Edit, &[(Some("nowhere"), "x")]),
            (ToolKind::Delete, &[]),
            (ToolKind::Move, &[]),
        ] {
            let verdict = judge(kind, diffs);
            assert!(asks(&verdict), "{kind:?} {diffs:?}: {verdict:?}");
        }
    }

    #[test]
    fn the_strictest_path_of_an_edit_decides() {
        let (repo, _) = scope();
        let root = repo.canonicalize().unwrap();
        std::fs::create_dir_all(root.join("a/src")).unwrap();
        let spec = "```connor\ncomponent a\nholds \"Two stays\"\n  by a.two\n```\n";
        std::fs::write(root.join("a/.connor.md"), spec).unwrap();
        let test = root.join("a/src/lib.rs");
        std::fs::write(&test, "fn two() {}\n").unwrap();
        let scope = CliScope::new(&root, ".").unwrap().auto_allow(true);
        let judge = |others: &[&str]| {
            let paths: Vec<PathBuf> = std::iter::once(test.clone())
                .chain(others.iter().map(|other| root.join(other)))
                .collect();
            let mut edit = info(ToolKind::Edit, &paths);
            edit.diffs = vec![whole(test.clone(), "fn two() { x() }\n")];
            (scope.judge("c1", &edit), {
                let asking = scope.clone().auto_allow(false);
                asking.judge("c1", &edit)
            })
        };
        // The evidence test alone asks only in `ask`.
        let (auto, asked) = judge(&[]);
        assert_eq!(auto, Verdict::Allow);
        let Verdict::Ask(ask) = asked else {
            panic!("an evidence edit asks in `ask`");
        };
        assert!(ask.reason.contains("Two stays"), "{}", ask.reason);
        // A later protected path still asks in `auto`, and a later refusal wins.
        for protected in ["connor-api.json", ".connor/settings.local.jsonc"] {
            let (Verdict::Ask(auto), Verdict::Ask(asked)) = judge(&[protected]) else {
                panic!("{protected} must ask in both modes");
            };
            assert!(auto.reason.contains(protected), "{}", auto.reason);
            assert_eq!(auto.reason, asked.reason);
        }
        let (auto, asked) = judge(&["connor-api.json", ".git/config"]);
        assert!(matches!(auto, Verdict::Deny(_)), "{auto:?}");
        assert!(matches!(asked, Verdict::Deny(_)), "{asked:?}");
    }

    #[test]
    fn protected_names_count_in_any_case() {
        let (repo, _) = scope();
        let root = repo.canonicalize().unwrap();
        for auto in [false, true] {
            let scope = CliScope::new(&root, ".").unwrap().auto_allow(auto);
            let edit = |path: &str| info(ToolKind::Edit, &[root.join(path)]);
            for path in [".connor/Settings.local.jsonc", "Connor-API.json"] {
                let verdict = scope.judge("c1", &edit(path));
                assert!(matches!(verdict, Verdict::Ask(_)), "{path}: {verdict:?}");
            }
            let verdict = scope.judge("c1", &edit(".GIT/config"));
            assert!(matches!(verdict, Verdict::Deny(_)), "{verdict:?}");
            let spec = scope.judge("c1", &edit("a/.Connor.md"));
            assert_eq!(matches!(spec, Verdict::Ask(_)), !auto, "{spec:?}");
            let mut meta = edit("a/.Connor.jsonc");
            let text = "{ \"status\": \"approved\" }";
            meta.diffs = vec![whole(root.join("a/.Connor.jsonc"), text)];
            let verdict = scope.judge("c1", &meta);
            assert!(matches!(verdict, Verdict::Deny(_)), "{verdict:?}");
        }
    }

    #[test]
    fn command_rules_decide_a_plain_line_before_the_default() {
        let (_repo, scope) = scope();
        let rule = |prefix: &str, action| crate::agent::CommandRule {
            prefix: prefix.to_string(),
            action,
        };
        let rules = CommandRules::new(vec![
            rule("git push", RuleAction::Deny),
            rule("npm test", RuleAction::Allow),
            rule("make", RuleAction::Ask),
        ]);
        let run = |scope: &CliScope, line: &str| {
            let mut info = info(ToolKind::Execute, &[]);
            info.raw_input = Some(json!({ "command": line }));
            scope.judge("c1", &info)
        };
        for auto in [false, true] {
            let scope = scope.clone().auto_allow(auto).with_rules(rules.clone());
            let Verdict::Deny(why) = run(&scope, "git push origin") else {
                panic!("a deny rule refuses without asking");
            };
            assert!(why.contains("`git push`"), "{why}");
            assert_eq!(run(&scope, "npm test -- -t x"), Verdict::Allow);
            assert!(
                matches!(run(&scope, "make all"), Verdict::Ask(_)),
                "ask in every mode"
            );
            // A shell operator: a deny rule holds, an allow rule does not cover the rest.
            let chained = run(&scope, "cd b && git push origin");
            assert!(matches!(chained, Verdict::Deny(_)), "{chained:?}");
            let chained = run(&scope, "npm test && ls");
            assert_eq!(matches!(chained, Verdict::Allow), auto, "{chained:?}");
        }
        // Plan mode refuses before any rule.
        let planned = scope.with_rules(rules).in_plan_mode(true);
        assert!(matches!(run(&planned, "npm test"), Verdict::Deny(_)));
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
    #[test]
    fn plan_mode_allows_connor_lead_tools_and_refuses_delegate() {
        let (_repo, scope) = scope();
        let planned = scope.in_plan_mode(true);
        let mut lead = info(ToolKind::Other, &[]);
        lead.title = "mcp__connor__list_threads".to_string();
        assert_eq!(planned.judge("c1", &lead), Verdict::Allow);
        lead.title = "mcp__connor__spawn_thread".to_string();
        assert_eq!(planned.judge("c1", &lead), Verdict::Allow);
        lead.title = "mcp__connor__delegate".to_string();
        assert!(matches!(planned.judge("c1", &lead), Verdict::Deny(_)));
    }

    /// The user's own hook allows what `permissions: auto` would.
    #[tokio::test]
    async fn the_users_own_hook_can_allow_but_never_a_guarded_file() {
        let (repo, scope) = scope();
        let root = repo.canonicalize().unwrap();
        let hook = HookEntry {
            event: crate::scope::HookEvent::PermissionRequest,
            command: ["echo", r#"{"decision":"allow"}"#]
                .map(str::to_string)
                .to_vec(),
            tools: Vec::new(),
            timeout_secs: None,
            home: Some(root.clone()),
        };
        crate::agent::USER_HOOKS
            .lock()
            .unwrap()
            .insert(root.clone(), vec![hook]);
        let thread = AgentThread::new("t1".into(), "a".into(), String::new());
        let scope = scope.with_hooks(&thread);
        for (path, want) in [
            ("b/f.txt", PermissionAnswer::Allow),
            ("a/.connor.md", PermissionAnswer::Allow),
            ("connor-api.json", PermissionAnswer::Ask),
        ] {
            let info = info(ToolKind::Edit, &[root.join(path)]);
            let Verdict::Ask(ask) = scope.judge("c1", &info) else {
                panic!("{path} asks");
            };
            assert_eq!(scope.ask_hooks(&ask, &info).await.0, want, "{path}");
        }
    }
}
