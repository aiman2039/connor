//! Scoped tools for the agent loop.
//!
//! - Reads: anywhere inside the repo.
//! - Writes: inside the active scope; elsewhere, or to a spec file or the API baseline,
//!   they need approval. `.git/`, `.connor-state/`, `.connor-cache/` and the session data
//!   (`~/.connor/repos`) are never writable. Paths cannot
//!   escape the repo (`..`, absolute paths, symlinks).
//! - Commands: an argv array, never a shell string. The user's command rules decide
//!   first (`rules.rs`); then allowlisted verify commands run directly; anything else
//!   needs approval.
//! - Change requests: `request_change` files a request for another component in Connor
//!   state (no repo file changes, no approval); the user decides.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::check_tool::{CHECK_TOOL, CheckToolHelpers};
use super::permissions::{EVIDENCE_TEST, OUTSIDE_SCOPE, USER_ONLY};
use super::proposal::ProposalHelpers;
use super::rules::{CommandRules, CommandStep};
use super::sandbox::{PROTECTED_DIRS, Sandbox, WritePolicy};
use super::scip_tool::{SCIP_TOOL, ScipToolHelpers};
use super::search::{GLOB_TOOL, GREP_TOOL, SearchToolHelpers};
use super::todo::TodoHelpers;
use super::ts_verify::TsVerifyHelpers;
use super::web_tool::{WEB_TOOL, WebToolHelpers};
use crate::agent::requests::{ChangeRequest, NewRequest, RequestStore};
use crate::agent::worktrees::scripts::WorktreeScriptHelpers;
use crate::api::BASELINE_FILE;
use crate::check::CheckTarget;
use crate::llm::ToolSpec;
use crate::process::{
    JobRequest, MAX_STREAM_BYTES, ProcessError, ProcessHelpers, ProcessJobs, ProcessRequest,
};
use crate::scope::{META_FILE, RepoTrust, ScopeHelpers, UserState};
use crate::spec::SpecDiff;

pub(in crate::agent) const MAX_READ_LINES: usize = 2000;
/// Bytes of a file that `read_file` and `edit_file` load into memory.
const MAX_READ_BYTES: u64 = 10 * 1024 * 1024;
pub(super) const MAX_OUTPUT_BYTES: usize = 30_000;
const COMMAND_TIMEOUT: Duration = Duration::from_mins(5);

/// Command prefixes that only read or verify. Matched on argv, not on a shell string.
const ALLOWED_COMMANDS: &[&[&str]] = &[
    &["cargo", "check"],
    &["cargo", "test"],
    &["cargo", "clippy"],
    &["cargo", "build"],
    &["cargo", "fmt", "--check"],
    &["cargo", "fmt", "--all", "--check"],
    &["cargo", "run", "-q", "-p", "connor-cli", "--", "check"],
    &["connor", "check"],
    &["git", "status"],
    &["git", "diff"],
    &["git", "log"],
    &["git", "show"],
    &["rg"],
    &["ls"],
];
/// Plan mode (`/plan`): the commands that still run, a read-only subset of
/// [`ALLOWED_COMMANDS`] that only read files. Anything that compiles or runs project
/// code (build scripts, proc macros, indexers) is left out: `cargo check`, `cargo
/// clippy`, `cargo test`, `cargo build`, `cargo run` and `connor check`. [`DENIED_FLAGS`] apply here too. Plan mode refuses everything else
/// without asking: writes, `request_change`, `delegate`, MCP tools, other commands.
const PLAN_COMMANDS: &[&[&str]] = &[
    &["git", "status"],
    &["git", "diff"],
    &["git", "log"],
    &["git", "show"],
    &["rg"],
    &["ls"],
    &["cargo", "fmt", "--check"],
    &["cargo", "fmt", "--all", "--check"],
];
/// Tools that only read (or keep the todo list or the plan), so plan mode runs them. `scip_query`
/// only in its cached form: with `refresh` it runs indexers, and plan mode refuses it.
const PLAN_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    GLOB_TOOL,
    GREP_TOOL,
    "load_rules",
    "todo",
    "propose_plan",
    // Asking the user changes nothing.
    super::ask::ASK_TOOL,
    SCIP_TOOL,
    // A lead thread's reads and its wait (#657), `thread_options` (#782) and
    // `stop_thread` (#779: stopping a child's run writes no file); `prompt_thread` is
    // refused, and `spawn_thread` runs only with `plan: true`.
    "list_threads",
    "read_thread",
    "wait_threads",
    "thread_options",
    "stop_thread",
    // It reads or stops what `run_command` was allowed to start.
    super::jobs::OUTPUT_TOOL,
    // Reading a public web page changes nothing.
    WEB_TOOL,
];
/// Read-only tools that never ask for approval: consecutive calls of these run at the
/// same time (`ToolHelpers::runs_in_parallel`). Only `web_fetch` can ask, in
/// `permissions: ask`; the runner then runs it alone (`AgentRunner::asks_to_fetch`). A new read-only tool joins here.
const PARALLEL_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    GLOB_TOOL,
    GREP_TOOL,
    "load_rules",
    SCIP_TOOL,
    WEB_TOOL,
];
/// Flags that make an allowlisted command write files or run other programs.
const DENIED_FLAGS: &[&str] = &[
    "--fix",
    "--output",
    "--target-dir",
    "--out-dir",
    "--artifact-dir",
    "--pre",
    "--hostname-bin",
    "--exec",
];

/// Cargo's download caches.
const CARGO_DOWNLOAD_DIRS: [&str; 2] = [".cargo/registry", ".cargo/git"];
/// Paths under the home folder a sandboxed command may write. Not all of `~/.cargo` or
/// `~/.rustup`: code placed in `~/.cargo/bin`, `~/.cargo/config.toml` or a toolchain
/// would run later outside the sandbox.
const HOME_WRITABLE: [&str; 8] = [
    CARGO_DOWNLOAD_DIRS[0],
    CARGO_DOWNLOAD_DIRS[1],
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
    ".npm",
    ".cache",
    "Library/Caches",
];

/// Where the tools may act.
pub struct ToolContext<'a> {
    /// Canonical repo root.
    pub workspace_root: &'a Path,
    /// Repo-relative scope folder, `.` for the whole repo.
    pub scope: &'a str,
    /// The thread the tools run for.
    pub thread_id: &'a str,
    /// Where `run_command` starts a command in the background; `None` = it does not.
    pub jobs: Option<&'a ProcessJobs>,
}

/// One write the gate checks: its repo path, where it goes, and the text it would leave.
#[derive(Clone, Copy)]
struct WriteRequest<'a> {
    rel: &'a str,
    path: &'a Path,
    proposed: &'a str,
}

/// Something only the user can allow.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Approval {
    /// A write to this repo-relative path.
    Write { path: String, reason: String },
    /// A command outside the allowlist.
    Command { argv: Vec<String> },
    /// A command the sandbox stopped from writing; approving runs it without the sandbox.
    Unsandboxed { argv: Vec<String>, output: String },
    /// A call to a tool of an MCP server.
    Mcp {
        server: String,
        tool: String,
        input: Value,
    },
    /// `web_fetch` of a page on a host the user did not allow yet (`permissions: ask`).
    /// Any allow holds for the host and the thread.
    Fetch { host: String, url: String },
    /// The turn-end gate holds the turn; allowing overrides it.
    TurnGate {
        /// New findings in the touched components, or why the gate could not verify.
        reason: String,
    },
    /// `ask_user`: a question with choices; the user's pick answers it.
    Question {
        question: String,
        choices: Vec<super::ask::QuestionChoice>,
        /// The user may add a note to the pick.
        allow_note: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolOutcome {
    Done { content: String, is_error: bool },
    NeedsApproval(Approval),
}

impl ToolOutcome {
    pub(super) fn ok(content: impl Into<String>) -> Self {
        Self::Done {
            content: content.into(),
            is_error: false,
        }
    }

    pub(super) fn error(content: impl Into<String>) -> Self {
        Self::Done {
            content: content.into(),
            is_error: true,
        }
    }
}

/// Whether to stop for approval or run because the user already allowed this call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Check,
    /// The user allowed this call; commands still run in the sandbox.
    Approved,
    /// The user allowed this command to run without the sandbox.
    Unsandboxed,
}

pub struct ToolHelpers;

impl ToolHelpers {
    /// The fixed tool set for every thread.
    pub fn specs() -> Vec<ToolSpec> {
        let spec = |name: &str, description: &str, schema: Value| ToolSpec {
            name: name.to_string(),
            description: description.to_string(),
            input_schema: schema,
        };
        let [glob, grep] = SearchToolHelpers::specs();
        vec![
            spec(
                "read_file",
                "Read a text file in the repo. Returns numbered lines. Use offset/limit for large files.",
                json!({ "type": "object", "properties": {
                    "path": { "type": "string", "description": "Repo-relative path" },
                    "offset": { "type": "integer", "description": "First line, 1-based" },
                    "limit": { "type": "integer", "description": "Number of lines" } },
                    "required": ["path"], "additionalProperties": false }),
            ),
            spec(
                "list_dir",
                "List a folder in the repo. Folders end with `/`.",
                json!({ "type": "object", "properties": {
                    "path": { "type": "string", "description": "Repo-relative folder, `.` for the root" } },
                    "required": ["path"], "additionalProperties": false }),
            ),
            glob,
            grep,
            spec(
                "write_file",
                "Create or overwrite a file. Writes outside the active scope need user approval.",
                json!({ "type": "object", "properties": {
                    "path": { "type": "string" }, "content": { "type": "string" } },
                    "required": ["path", "content"], "additionalProperties": false }),
            ),
            spec(
                "edit_file",
                "Replace one exact, unique occurrence of old_string with new_string (every occurrence with replace_all). For several changes in one file, give `edits` instead: they apply in order, all or none. Read the file first.",
                json!({ "type": "object", "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence, not one unique one" },
                    "edits": { "type": "array", "minItems": 1, "description": "Hunks applied in order to the text the hunks before them left; use instead of old_string/new_string",
                        "items": { "type": "object", "properties": {
                            "old_string": { "type": "string" }, "new_string": { "type": "string" } },
                            "required": ["old_string", "new_string"], "additionalProperties": false } } },
                    "required": ["path"], "additionalProperties": false }),
            ),
            spec(
                "run_command",
                "Run a program with arguments (argv, no shell) from the repo root. Verify commands such as `cargo test`, `cargo clippy`, `connor check`, `git diff`, `rg`, and in a trusted repo `tsc --noEmit`, `vitest run`, `eslint` (direct, `npx --no-install <tool>` or `<dir>/node_modules/.bin/<tool>`; never `npm run`) run directly; others need user approval.",
                json!({ "type": "object", "properties": {
                    "argv": { "type": "array", "items": { "type": "string" }, "minItems": 1 } },
                    "required": ["argv"], "additionalProperties": false }),
            ),
            spec(
                "load_rules",
                "Load the rules (AGENTS.md, CLAUDE.md, .cursor/rules, AGENTS.override.md, .connor.jsonc rules) of a folder below the active scope before you work there. Rules of the scope and its parents are already in the system prompt.",
                json!({ "type": "object", "properties": {
                    "path": { "type": "string", "description": "Repo-relative folder" } },
                    "required": ["path"], "additionalProperties": false }),
            ),
            spec(
                "request_change",
                "Ask for a change in another component (a folder with `.connor.jsonc` outside the active scope) instead of editing it. The user decides whether to open it as a new thread scoped to that component.",
                json!({ "type": "object", "properties": {
                    "component": { "type": "string", "description": "Repo-relative component folder" },
                    "title": { "type": "string", "description": "One line: the change you need" },
                    "details": { "type": "string", "description": "Why, what exactly, and how you will use it" } },
                    "required": ["component", "title", "details"], "additionalProperties": false }),
            ),
            spec(
                "delegate",
                "Hand a self-contained task to a sub-agent scoped to a child component (a folder with `.connor.jsonc` inside your active scope, not the scope itself). It runs to the end with that component's rules and returns its final message and the files it wrote. For a component outside your scope, use `request_change` instead.",
                json!({ "type": "object", "properties": {
                    "component": { "type": "string", "description": "Repo-relative child component folder" },
                    "task": { "type": "string", "description": "What the sub-agent must do and report back" } },
                    "required": ["component", "task"], "additionalProperties": false }),
            ),
            TodoHelpers::spec(),
            ProposalHelpers::spec(),
            super::ask::AskHelpers::spec(),
            CheckToolHelpers::spec(),
            ScipToolHelpers::spec(),
            WebToolHelpers::spec(),
        ]
    }

    /// Why plan mode refuses this call, or `None` when it may run: a reading tool
    /// (`scip_query` without `refresh`), or `run_command` with a command on
    /// [`PLAN_COMMANDS`].
    pub(in crate::agent) fn plan_refusal(name: &str, input: &Value) -> Option<String> {
        let refreshes = name == SCIP_TOOL && ScipToolHelpers::refreshes(input);
        // A read-only child (#782) never widens plan mode: it runs in plan mode too.
        let reader = name == "spawn_thread" && input.get("plan") == Some(&Value::Bool(true));
        if (PLAN_TOOLS.contains(&name) && !refreshes)
            || reader
            || (name == "run_command" && Self::plan_allowed(&Self::argv(input)))
        {
            return None;
        }
        let commands: Vec<String> = PLAN_COMMANDS.iter().map(|c| c.join(" ")).collect();
        let what = if refreshes {
            format!(
                "`{name}` with `refresh` does not run (it runs the indexers); call it without `refresh` to read the index on disk"
            )
        } else {
            format!("`{name}` does not run")
        };
        Some(format!(
            "refused: plan mode is on, so {what}. Only {} (without `refresh`) and these commands run: {}. Do not try other ways to change files; finish by proposing a plan (the steps and the files to change). The user turns plan mode off with `/plan off`.",
            PLAN_TOOLS.join(", "),
            commands.join(", ")
        ))
    }

    /// Whether this call only reads and never asks for approval, so the runner may run
    /// it at the same time as its neighbours: a tool on [`PARALLEL_TOOLS`]
    /// (`scip_query` without `refresh`).
    pub(in crate::agent) fn runs_in_parallel(name: &str, input: &Value) -> bool {
        PARALLEL_TOOLS.contains(&name) && !(name == SCIP_TOOL && ScipToolHelpers::refreshes(input))
    }

    /// The `argv` array of a `run_command` input; empty when it is missing.
    pub(in crate::agent) fn argv(input: &Value) -> Vec<String> {
        input
            .get("argv")
            .and_then(Value::as_array)
            .map_or_default(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
    }

    pub async fn execute(
        ctx: &ToolContext<'_>,
        name: &str,
        input: &Value,
        gate: Gate,
    ) -> ToolOutcome {
        let result = match name {
            "read_file" => Self::read_file(ctx, input),
            "load_rules" => Self::load_rules(ctx, input),
            "list_dir" => Self::list_dir(ctx, input),
            "write_file" => Self::write_file(ctx, input, gate),
            "edit_file" => Self::edit_file(ctx, input, gate),
            "run_command" => Self::run_command(ctx, input, gate).await,
            super::jobs::OUTPUT_TOOL => {
                super::jobs::JobTools::output(ctx.jobs, input).map(ToolOutcome::ok)
            }
            "request_change" => Self::request_change(ctx, input),
            CHECK_TOOL => Self::connor_check(ctx, input).await,
            GLOB_TOOL => SearchToolHelpers::glob(ctx.workspace_root, ctx.scope, input)
                .map(|text| ToolOutcome::ok(Self::cap(text))),
            GREP_TOOL => SearchToolHelpers::grep(ctx.workspace_root, ctx.scope, input)
                .map(|text| ToolOutcome::ok(Self::cap(text))),
            SCIP_TOOL => ScipToolHelpers::run(ctx.workspace_root, ctx.scope, input)
                .await
                .map(|text| ToolOutcome::ok(Self::cap(text))),
            WEB_TOOL => WebToolHelpers::run(input).await.map(ToolOutcome::ok),
            "delegate" | "todo" | "propose_plan" | "spawn_thread" | "list_threads"
            | "read_thread" | "wait_threads" | "prompt_thread" | "stop_thread" => {
                Err(format!("`{name}` runs only inside the agent loop"))
            }
            other => Err(format!("unknown tool `{other}`")),
        };
        result.unwrap_or_else(ToolOutcome::error)
    }

    fn read_file(ctx: &ToolContext<'_>, input: &Value) -> Result<ToolOutcome, String> {
        let (rel, path) = Self::resolve(ctx, &Self::str_arg(input, "path")?)?;
        // `resolve` followed symlinks, so a link to `.env` is refused too.
        if rel.split('/').any(ScopeHelpers::secret_name) {
            return Err(format!(
                "`{rel}` may hold secrets, so read_file does not return it. Ask the user for the values you need."
            ));
        }
        let (text, cut) = Self::read_limited(&path)?;
        let offset = Self::usize_arg(input, "offset").unwrap_or(1).max(1);
        let limit = Self::usize_arg(input, "limit")
            .unwrap_or(MAX_READ_LINES)
            .min(MAX_READ_LINES);
        let total = text.lines().count();
        let mut out = String::new();
        for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
            let _ = writeln!(out, "{:>6}\t{line}", i + 1);
        }
        if offset - 1 + limit < total {
            out.push_str(&format!(
                "[{total} lines total; use offset/limit to read more]\n"
            ));
        }
        if cut {
            out.push_str(&format!(
                "[file is larger than {MAX_READ_BYTES} bytes: only the start was read; use `rg` for the rest]\n"
            ));
        }
        if !Self::in_scope(ctx.scope, &rel) {
            out.insert_str(
                0,
                &format!(
                    "[outside the active scope `{}`: read only; its component's rules come with the result when they are not in the prompt]\n",
                    ctx.scope
                ),
            );
        }
        Ok(ToolOutcome::ok(Self::cap(out)))
    }

    /// The text of a file, at most [`MAX_READ_BYTES`], and whether the file is longer. A
    /// cut file ends at its last full line, so the cut never splits a character.
    fn read_limited(path: &Path) -> Result<(String, bool), String> {
        let cannot = |err: std::io::Error| format!("cannot read: {err}");
        let file = std::fs::File::open(path).map_err(cannot)?;
        let mut bytes = Vec::new();
        file.take(MAX_READ_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
        let cut = bytes.len() as u64 > MAX_READ_BYTES;
        if cut {
            bytes.truncate(bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| "cannot read: stream did not contain valid UTF-8".to_string())?;
        Ok((text, cut))
    }

    /// Rules of every folder from just below the scope down to `path` (folders at or
    /// above the scope are already in the system prompt).
    fn load_rules(ctx: &ToolContext<'_>, input: &Value) -> Result<ToolOutcome, String> {
        let (rel, path) = Self::resolve(ctx, &Self::str_arg(input, "path")?)?;
        if !path.is_dir() {
            return Err(format!("`{rel}` is not a folder"));
        }
        let scope = ScopeHelpers::normalize_rel_folder(ctx.scope);
        let folders: Vec<String> = ScopeHelpers::folder_chain(&rel)
            .into_iter()
            .filter(|f| f != "." && f != &scope && !scope.starts_with(&format!("{f}/")))
            .collect();
        let mut out = String::new();
        for folder in &folders {
            for (label, text) in ScopeHelpers::folder_rules(ctx.workspace_root, folder) {
                let _ = write!(out, "## {label}\n{}\n\n", text.trim());
            }
        }
        if !Self::in_scope(ctx.scope, &rel) {
            out.insert_str(
                0,
                &format!(
                    "[`{rel}` is outside the active scope `{}`; these rules apply to that folder only]\n",
                    ctx.scope
                ),
            );
        }
        if out.trim().is_empty() {
            out =
                format!("No extra rules for `{rel}` beyond the ones already in the system prompt.");
        }
        Ok(ToolOutcome::ok(Self::cap(out)))
    }

    fn list_dir(ctx: &ToolContext<'_>, input: &Value) -> Result<ToolOutcome, String> {
        let (_, path) = Self::resolve(ctx, &Self::str_arg(input, "path")?)?;
        let mut names: Vec<String> = std::fs::read_dir(&path)
            .map_err(|err| format!("cannot list: {err}"))?
            .flatten()
            .filter(|e| e.file_name() != ".git")
            .map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if e.path().is_dir() {
                    format!("{name}/")
                } else {
                    name
                }
            })
            .collect();
        names.sort();
        Ok(ToolOutcome::ok(Self::cap(names.join("\n"))))
    }

    fn write_file(ctx: &ToolContext<'_>, input: &Value, gate: Gate) -> Result<ToolOutcome, String> {
        let (rel, path) = Self::resolve(ctx, &Self::str_arg(input, "path")?)?;
        let content = Self::str_arg(input, "content")?;
        let write = WriteRequest {
            rel: &rel,
            path: &path,
            proposed: &content,
        };
        if let Some(approval) = Self::write_gate(ctx, &write, gate)? {
            return Ok(ToolOutcome::NeedsApproval(approval));
        }
        let before = std::fs::read_to_string(&path).unwrap_or_default();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create folder: {err}"))?;
        }
        std::fs::write(&path, content.as_bytes()).map_err(|err| format!("cannot write: {err}"))?;
        Ok(ToolOutcome::ok(format!(
            "wrote {rel} ({}, {} bytes)",
            Self::line_counts(&before, &content),
            content.len()
        )))
    }

    fn edit_file(ctx: &ToolContext<'_>, input: &Value, gate: Gate) -> Result<ToolOutcome, String> {
        let (rel, path) = Self::resolve(ctx, &Self::str_arg(input, "path")?)?;
        let hunks = Self::edit_hunks(input)?;
        let replace_all = input
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (text, cut) = Self::read_limited(&path)?;
        if cut {
            return Err(format!(
                "`{rel}` is larger than {MAX_READ_BYTES} bytes, too large to edit"
            ));
        }
        let edited = Self::apply_hunks(&rel, text.clone(), &hunks, replace_all)?;
        let write = WriteRequest {
            rel: &rel,
            path: &path,
            proposed: &edited,
        };
        if let Some(approval) = Self::write_gate(ctx, &write, gate)? {
            return Ok(ToolOutcome::NeedsApproval(approval));
        }
        std::fs::write(&path, &edited).map_err(|err| format!("cannot write: {err}"))?;
        let counts = Self::line_counts(&text, &edited);
        Ok(ToolOutcome::ok(match hunks.len() {
            1 => format!("edited {rel} ({counts})"),
            n => format!("edited {rel} ({counts}, {n} hunks)"),
        }))
    }

    /// `+2 -1`: the lines a change adds and removes.
    fn line_counts(before: &str, after: &str) -> String {
        let diff = similar::TextDiff::from_lines(before, after);
        let count = |tag| diff.iter_all_changes().filter(|c| c.tag() == tag).count();
        format!(
            "+{} -{}",
            count(similar::ChangeTag::Insert),
            count(similar::ChangeTag::Delete)
        )
    }

    /// The unified diff a `write_file` or `edit_file` call would make now, for the
    /// permission request. Writes nothing. `None` for another tool, a secret file, a file
    /// that is too large, or a call that would fail.
    pub fn preview_write(workspace_root: &Path, name: &str, input: &Value) -> Option<String> {
        let raw = Self::str_arg(input, "path").ok()?;
        let (rel, path) = Self::resolve_in(workspace_root, &raw).ok()?;
        if rel.split('/').any(ScopeHelpers::secret_name) {
            return None;
        }
        let before = if path.exists() {
            let (text, cut) = Self::read_limited(&path).ok()?;
            (!cut).then_some(text)?
        } else {
            String::new()
        };
        let after = match name {
            "write_file" => Self::str_arg(input, "content").ok()?,
            "edit_file" => {
                let hunks = Self::edit_hunks(input).ok()?;
                let replace_all = input
                    .get("replace_all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Self::apply_hunks(&rel, before.clone(), &hunks, replace_all).ok()?
            }
            _ => return None,
        };
        Some(
            similar::TextDiff::from_lines(&before, &after)
                .unified_diff()
                .context_radius(2)
                .to_string(),
        )
    }

    /// The `(old_string, new_string)` pairs of an `edit_file` call: `edits`, or the
    /// single top-level pair; not both. Some models fill every optional field, so the form
    /// that holds only empty strings counts as not given when the other one is.
    fn edit_hunks(input: &Value) -> Result<Vec<(String, String)>, String> {
        let blank = |v: &Value| {
            ["old_string", "new_string"]
                .iter()
                .all(|key| v.get(key).is_none_or(|s| s.is_null() || s == ""))
        };
        let pair = !blank(input);
        let filler = |edits: &Value| {
            edits.is_null()
                || edits
                    .as_array()
                    .is_some_and(|items| items.iter().all(blank))
        };
        let Some(edits) = input.get("edits").filter(|e| !(pair && filler(e))) else {
            return Ok(vec![(
                Self::str_arg(input, "old_string")?,
                Self::str_arg(input, "new_string")?,
            )]);
        };
        if pair {
            return Err("give `edits` or `old_string`/`new_string`, not both".to_string());
        }
        let items = edits
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or("`edits` must be a non-empty array")?;
        items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let arg =
                    |key| Self::str_arg(item, key).map_err(|err| format!("edits[{i}]: {err}"));
                Ok((arg("old_string")?, arg("new_string")?))
            })
            .collect()
    }

    /// Applies each hunk in order to the text the hunks before it left. A hunk that does
    /// not match (or, without `replace_all`, matches more than once) fails the whole
    /// edit, so nothing is written.
    fn apply_hunks(
        rel: &str,
        mut text: String,
        hunks: &[(String, String)],
        replace_all: bool,
    ) -> Result<String, String> {
        for (i, (old, new)) in hunks.iter().enumerate() {
            let which = if hunks.len() == 1 {
                "`old_string`".to_string()
            } else {
                format!("edits[{i}]: `old_string`")
            };
            if old.is_empty() {
                return Err(format!("{which} is empty; use write_file to create a file"));
            }
            match text.matches(old.as_str()).count() {
                0 => return Err(format!("{which} not found in {rel}")),
                1 => {}
                _ if replace_all => {}
                n => {
                    return Err(format!(
                        "{which} occurs {n} times in {rel}; add context to make it unique, or set replace_all"
                    ));
                }
            }
            text = if replace_all {
                text.replace(old.as_str(), new)
            } else {
                text.replacen(old.as_str(), new, 1)
            };
        }
        Ok(text)
    }

    /// `connor_check`: the findings of the named component, or of the one that holds the
    /// scope.
    async fn connor_check(ctx: &ToolContext<'_>, input: &Value) -> Result<ToolOutcome, String> {
        let target = match input.get("component").and_then(Value::as_str) {
            Some(raw) => CheckTarget::Named(Self::resolve(ctx, raw)?.0),
            None => CheckTarget::Holding(ctx.scope.to_string()),
        };
        CheckToolHelpers::run(ctx.workspace_root, target)
            .await
            .map(ToolOutcome::ok)
    }

    /// Files a change request for a component outside the scope. Writes Connor state only.
    fn request_change(ctx: &ToolContext<'_>, input: &Value) -> Result<ToolOutcome, String> {
        let (component, path) = Self::resolve(ctx, &Self::str_arg(input, "component")?)?;
        let title = Self::str_arg(input, "title")?;
        let details = Self::str_arg(input, "details")?;
        if title.trim().is_empty() {
            return Err("`title` is empty".to_string());
        }
        if !path.join(META_FILE).is_file() {
            let hint = Self::owner(ctx.workspace_root, &component)
                .map_or_default(|owner| format!("; the component that owns it is `{owner}`"));
            return Err(format!(
                "`{component}` is not a component folder (no `{META_FILE}`){hint}"
            ));
        }
        if Self::in_scope(ctx.scope, &component) {
            return Err(format!(
                "`{component}` is inside your scope `{}`; make the change directly",
                ctx.scope
            ));
        }
        let request = ChangeRequest::open(NewRequest {
            from_thread: ctx.thread_id,
            from_scope: ctx.scope,
            component: &component,
            title: &title,
            details: &details,
        });
        RequestStore::for_thread_root(ctx.workspace_root)
            .save(&request)
            .map_err(|err| err.to_string())?;
        Ok(ToolOutcome::ok(format!(
            "filed change request `{}` for `{component}`. The user decides whether to open it as a thread scoped to `{component}`; do not edit `{component}` yourself. Continue with the work in your scope.",
            request.id
        )))
    }

    /// The child component a `delegate` call may hand work to: a folder with
    /// `.connor.jsonc` strictly inside the scope. Returns its repo-relative path.
    pub(in crate::agent) fn delegate_target(
        ctx: &ToolContext<'_>,
        raw: &str,
    ) -> Result<String, String> {
        Self::component_target(ctx, raw, false)
    }

    /// The component a lead's `spawn_thread` call (#657) may start a thread on: a folder
    /// with `.connor.jsonc` inside the lead's scope or equal to it.
    pub(in crate::agent) fn spawn_target(
        ctx: &ToolContext<'_>,
        raw: &str,
    ) -> Result<String, String> {
        Self::component_target(ctx, raw, true)
    }

    fn component_target(
        ctx: &ToolContext<'_>,
        raw: &str,
        allow_scope: bool,
    ) -> Result<String, String> {
        let (component, path) = Self::resolve(ctx, raw)?;
        let scope = ScopeHelpers::normalize_rel_folder(ctx.scope);
        if component == scope && !allow_scope {
            return Err(format!(
                "`{component}` is your own scope; do the work directly"
            ));
        }
        if !Self::in_scope(ctx.scope, &component) {
            let what = if allow_scope {
                "start threads"
            } else {
                "delegate"
            };
            return Err(format!(
                "`{component}` is not a component inside your scope `{scope}`; you may {what} only inside your scope. For a change in another component, call `request_change`."
            ));
        }
        if !path.join(META_FILE).is_file() {
            let hint = Self::owner(ctx.workspace_root, &component)
                .map_or_default(|owner| format!("; the component that owns it is `{owner}`"));
            return Err(format!(
                "`{component}` is not a component folder (no `{META_FILE}`){hint}"
            ));
        }
        Ok(component)
    }

    /// Deepest folder at or above `rel` with a `.connor.jsonc`.
    fn owner(root: &Path, rel: &str) -> Option<String> {
        Path::new(rel)
            .ancestors()
            .map(|p| p.to_string_lossy().to_string())
            .map(|p| if p.is_empty() { ".".to_string() } else { p })
            .find(|p| root.join(p).join(META_FILE).is_file())
    }

    /// The tool result for a call the user denied. A denied write outside the scope
    /// points to `request_change`.
    pub fn denied(approval: &Approval, scope: &str) -> String {
        match approval {
            Approval::Write { path, .. } if !Self::in_scope(scope, path) => format!(
                "denied by the user. `{path}` is outside your scope `{scope}`: do not edit it; to ask for this change, call `request_change` with the component that owns it."
            ),
            Approval::Question { .. } => {
                "The user chose not to answer; decide yourself and say what you chose.".to_string()
            }
            _ => "denied by the user".to_string(),
        }
    }

    async fn run_command(
        ctx: &ToolContext<'_>,
        input: &Value,
        gate: Gate,
    ) -> Result<ToolOutcome, String> {
        let argv = Self::argv(input);
        let Some(program) = argv.first() else {
            return Err("`argv` must be a non-empty array of strings".to_string());
        };
        // Plan mode refused before this; then a rule, the allowlist, the default (#848).
        let step = CommandRules::current().step(&argv, gate == Gate::Check, || {
            Self::auto_allowed(ctx.workspace_root, &argv)
        });
        match step {
            CommandStep::Run => {}
            CommandStep::Ask => return Ok(ToolOutcome::NeedsApproval(Approval::Command { argv })),
            CommandStep::Deny(reason) => return Err(reason),
        }
        let sandbox = if gate == Gate::Unsandboxed {
            Sandbox::None
        } else {
            Sandbox::detect()
        };
        let policy = Self::write_policy(ctx);
        let specs_before = (sandbox != Sandbox::None).then(|| policy.spec_files());
        let wrapped = sandbox.wrap(
            &crate::scope::GitHelpers::agent_argv(ctx.workspace_root, &argv),
            &policy,
        );
        let env = WorktreeScriptHelpers::env(ctx.workspace_root);
        if input["background"] == true {
            let jobs = ctx
                .jobs
                .ok_or("this thread runs no commands in the background; leave out `background`")?;
            let id = jobs
                .start(JobRequest {
                    name: argv.join(" "),
                    argv: wrapped,
                    cwd: ctx.workspace_root.to_path_buf(),
                    env,
                    max_bytes: MAX_STREAM_BYTES,
                    at_end: Box::new(move |text| {
                        let new = specs_before.map_or_default(|old| policy.new_spec_files(&old));
                        Self::after_job(sandbox, &new, text)
                    }),
                })
                .map_err(|err| format!("cannot run `{program}`: {err}"))?;
            let note = if gate != Gate::Unsandboxed && sandbox == Sandbox::None {
                "(no OS sandbox available: it runs unsandboxed)\n"
            } else {
                ""
            };
            return Ok(ToolOutcome::ok(format!(
                "{note}started in the background as {id}; you hear when it ends, and `command_output` shows its output"
            )));
        }
        let output = ProcessHelpers::run(ProcessRequest {
            argv: &wrapped,
            cwd: ctx.workspace_root,
            stdin: None,
            env: &env,
            timeout: COMMAND_TIMEOUT,
            max_stream_bytes: MAX_STREAM_BYTES,
        })
        .await
        .map_err(|err| match err {
            ProcessError::TimedOut => format!("timed out after {}s", COMMAND_TIMEOUT.as_secs()),
            other => format!("cannot run `{program}`: {other}"),
        })?;
        let text = output.text();
        let code = output
            .status
            .code()
            .map_or("signal".to_string(), |c| c.to_string());
        let new_specs = specs_before.map_or_default(|before| policy.remove_new_spec_files(&before));
        if !new_specs.is_empty() {
            return Ok(ToolOutcome::NeedsApproval(Approval::Unsandboxed {
                argv,
                output: format!(
                    "the sandbox removed new component files: {}\n{}",
                    new_specs.join(", "),
                    Self::cap_tail(&text)
                ),
            }));
        }
        if !output.status.success() && sandbox.blocked_write(&text) {
            return Ok(ToolOutcome::NeedsApproval(Approval::Unsandboxed {
                argv,
                output: Self::cap_tail(&text),
            }));
        }
        let note = if gate != Gate::Unsandboxed && sandbox == Sandbox::None {
            "(no OS sandbox available: ran unsandboxed)\n"
        } else {
            ""
        };
        let content = format!("{note}exit {code}\n{}", Self::cap_tail(&text));
        Ok(if output.status.success() {
            ToolOutcome::ok(content)
        } else {
            ToolOutcome::error(content)
        })
    }

    /// What a background command leaves for the model when it ends. New component files are
    /// only named, not removed as after a command it waits for: the user or an approved write
    /// may have made them meanwhile. The turn-end gate looks at them.
    fn after_job(sandbox: Sandbox, new_specs: &[String], text: &str) -> String {
        let mut notes = String::new();
        if !new_specs.is_empty() {
            let _ = writeln!(
                notes,
                "[new component files since it started: {}]",
                new_specs.join(", ")
            );
        }
        if sandbox.blocked_write(text) {
            notes.push_str(
                "[the sandbox stopped a write; to ask the user to run it without the sandbox, run it without `background`]\n",
            );
        }
        notes
    }

    /// What a sandboxed command may write: the scope, build output in the repo, temp dirs,
    /// and the toolchain caches in the home folder. Never `.connor-cache`.
    fn write_policy(ctx: &ToolContext<'_>) -> WritePolicy {
        Self::policy(ctx.workspace_root, ctx.workspace_root.join(ctx.scope))
    }

    // Only the user's settings can grant access. Never read a project's .kache.toml.
    fn kache_store(home: &Path) -> Option<PathBuf> {
        if let Some(store) = crate::config::LayeredSettings::var("KACHE_CACHE_DIR") {
            return Some(PathBuf::from(store));
        }
        let text = std::fs::read_to_string(home.join(".config/kache/config.toml")).ok()?;
        let config: toml::Value = toml::from_str(&text).ok()?;
        Some(PathBuf::from(
            config.get("cache")?.get("local_store")?.as_str()?,
        ))
    }

    // Cargo and the kache test runner share these locks with target cleanup.
    // Do not follow a link from a writable lock directory into a protected folder.
    fn kache_locks(store: &Path) -> Vec<PathBuf> {
        if !store.is_absolute() || !store.canonicalize().is_ok_and(|real| real == store) {
            return Vec::new();
        }
        ["target-use.lock", "target-use.d", "target-use.holders"]
            .map(|name| store.join(name))
            .into_iter()
            .filter(|path| path.canonicalize().is_ok_and(|real| real == *path))
            .collect()
    }

    /// [`Self::write_policy`] for a writable `scope` folder (absolute).
    pub(in crate::agent) fn policy(root: &Path, scope: PathBuf) -> WritePolicy {
        // Bubblewrap keeps only an existing folder read-only: otherwise a command could make
        // `.connor-cache` and plant an index in it.
        let _ = std::fs::create_dir_all(root.join(".connor-cache"));
        let mut writable = vec![
            scope.clone(),
            root.join("target"),
            std::env::temp_dir(),
            PathBuf::from("/tmp"),
        ];
        if let Some(home) = crate::scope::UserHome::dir() {
            // Both folders must exist: a missing writable path is skipped by the sandbox.
            for dir in CARGO_DOWNLOAD_DIRS {
                let _ = std::fs::create_dir_all(home.join(dir));
            }
            writable.extend(HOME_WRITABLE.iter().map(|cache| home.join(cache)));
            if let Some(store) = Self::kache_store(&home) {
                writable.extend(Self::kache_locks(&store));
            }
        }
        // The same for the session data, when a writable folder holds the home folder.
        if let Some(sessions) = UserState::repos_dir(root)
            && writable.iter().any(|dir| sessions.starts_with(dir))
        {
            let _ = UserState::make_repos_dir(&sessions);
        }
        WritePolicy {
            root: root.to_path_buf(),
            scope,
            writable,
        }
    }

    /// Runs without asking. In an untrusted repo only commands that run no repo code do.
    fn auto_allowed(root: &Path, argv: &[String]) -> bool {
        Self::command_allowed(RepoTrust::is_trusted(root), Sandbox::detect(), argv)
    }

    /// [`Self::auto_allowed`] for a repo that is `trusted` or not, on a machine with
    /// `sandbox`. TypeScript verify commands ([`TsVerifyHelpers`], #646) run repo code, so
    /// only a trusted repo with an OS sandbox runs them without asking; [`DENIED_FLAGS`]
    /// apply to them too.
    fn command_allowed(trusted: bool, sandbox: Sandbox, argv: &[String]) -> bool {
        if !trusted {
            return Self::plan_allowed(argv);
        }
        Self::allowed(argv)
            || (sandbox != Sandbox::None
                && TsVerifyHelpers::allowed(argv)
                && Self::no_denied_flags(argv))
    }

    fn allowed(argv: &[String]) -> bool {
        Self::matches(ALLOWED_COMMANDS, argv)
    }

    fn plan_allowed(argv: &[String]) -> bool {
        Self::matches(PLAN_COMMANDS, argv)
    }

    /// `true` when plan mode runs the shell line `command` of a CLI agent: one read-only
    /// command on [`PLAN_COMMANDS`] with no shell operator, substitution or redirect.
    pub fn plan_allows_line(command: &str) -> bool {
        const SHELL_CHARS: &[char] = &[';', '|', '&', '<', '>', '$', '`', '(', ')', '{', '}', '\n'];
        !command.contains(SHELL_CHARS)
            && shlex::split(command).is_some_and(|argv| Self::plan_allowed(&argv))
    }

    /// `argv` starts with one of `prefixes` and has no [`DENIED_FLAGS`].
    fn matches(prefixes: &[&[&str]], argv: &[String]) -> bool {
        let prefix_ok = prefixes.iter().any(|prefix| {
            argv.len() >= prefix.len() && prefix.iter().zip(argv).all(|(a, b)| *a == b)
        });
        prefix_ok && Self::no_denied_flags(argv)
    }

    fn no_denied_flags(argv: &[String]) -> bool {
        !argv.iter().any(|arg| {
            DENIED_FLAGS
                .iter()
                .any(|flag| arg == flag || arg.starts_with(&format!("{flag}=")))
        })
    }

    /// The folder no agent may write in that holds `path` (repo-relative, or absolute when
    /// it is outside the repo).
    pub fn protected_dir(path: &Path) -> Option<&'static str> {
        path.components().find_map(|part| {
            PROTECTED_DIRS
                .into_iter()
                .find(|dir| part.as_os_str().eq_ignore_ascii_case(dir))
        })
    }

    /// `true` for a checkout's local settings file: its scripts run unsandboxed. The case
    /// of the name does not count, as on a disk that ignores it.
    pub fn local_settings(path: &Path) -> bool {
        let path = path.to_string_lossy().to_ascii_lowercase();
        Path::new(&path).ends_with(crate::config::LOCAL_FILE)
    }

    /// `None` when the write may go ahead; otherwise what to ask the user.
    fn write_gate(
        ctx: &ToolContext<'_>,
        write: &WriteRequest<'_>,
        gate: Gate,
    ) -> Result<Option<Approval>, String> {
        let WriteRequest {
            rel,
            path,
            proposed,
        } = *write;
        // Protected names count in any case: on a disk that ignores case they are one file.
        // A nested repo has its own `.git`.
        if let Some(folder) = Self::protected_dir(Path::new(rel)) {
            return Err(format!("writes to `{folder}/` are not allowed"));
        }
        if UserState::holds(ctx.workspace_root, path) {
            return Err("writes to Connor's session data are not allowed".to_string());
        }
        let name = Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        // Approval is the owner's (`connor approve`): refused even when the
        // user would approve the write.
        if name.eq_ignore_ascii_case(META_FILE) {
            let current = std::fs::read_to_string(path).ok();
            if let Some(field) = ScopeHelpers::review_field_changed(current.as_deref(), proposed) {
                return Err(format!(
                    "agents cannot change `{field}` in `{META_FILE}`: only the owner approves a component (`connor approve`); keep `status`, `factsHash` and `facts` as they are"
                ));
            }
        }
        if gate == Gate::Approved {
            return Ok(None);
        }
        let reason = if name.eq_ignore_ascii_case(crate::spec::SPEC_FILE) {
            format!(
                "`{name}` defines the component; changes need approval{}",
                Self::spec_edit(rel, path, proposed)
            )
        } else if name.eq_ignore_ascii_case(META_FILE) {
            let current = std::fs::read_to_string(path).ok();
            match ScopeHelpers::meta_needs_user(current.as_deref(), proposed) {
                Some(why) => format!("`{rel}` {why}; {USER_ONLY}"),
                None => format!("`{name}` defines the component; changes need approval"),
            }
        } else if rel.eq_ignore_ascii_case(BASELINE_FILE) {
            format!("`{rel}` is the approved public API; changes need approval")
        } else if rel.eq_ignore_ascii_case(crate::config::LOCAL_FILE) {
            format!(
                "`{rel}` holds your settings and worktree scripts (they run unsandboxed); changes need approval"
            )
        } else if let Some(note) = Self::evidence_edit(ctx.workspace_root, rel, path, proposed) {
            note
        } else if !Self::in_scope(ctx.scope, rel) {
            format!("`{rel}` {OUTSIDE_SCOPE} `{}`", ctx.scope)
        } else {
            return Ok(None);
        };
        Ok(Some(Approval::Write {
            path: rel.to_string(),
            reason,
        }))
    }

    /// The approval text for a write that changes a test behind a `holds` statement (a
    /// spec change); `None` when it changes none. Adding tests needs no approval.
    fn evidence_edit(root: &Path, rel: &str, path: &Path, proposed: &str) -> Option<String> {
        let old = std::fs::read_to_string(path).ok()?;
        let changed = crate::check::EvidenceGuard::changed_statements(root, rel, &old, proposed);
        let quoted: Vec<String> = changed.iter().map(|s| format!("\"{s}\"")).collect();
        (!quoted.is_empty()).then(|| {
            format!(
                "`{rel}` {EVIDENCE_TEST} a statement; changes need approval\nWeakens: changes the test that proves {}\n(Deleting or renaming the test without changing the spec fails `connor check`: C0029.)",
                quoted.join(", ")
            )
        })
    }

    /// What a `.connor.md` write does to the rules, for the approval text; empty when the
    /// rules do not change. A text that does not parse cannot be judged, so it says that.
    fn spec_edit(rel: &str, path: &Path, proposed: &str) -> String {
        let folder = rel.rsplit_once('/').map_or(".", |(dir, _)| dir);
        let Ok(new) = crate::spec::SpecParser::parse(proposed, folder) else {
            return "\nThe new text is not a valid spec, so the edit cannot be judged as tightening or weakening.".to_string();
        };
        let old = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| crate::spec::SpecParser::parse(&text, folder).ok());
        SpecDiff::between(old.as_ref(), &new).describe()
    }

    fn in_scope(scope: &str, rel: &str) -> bool {
        let scope = ScopeHelpers::normalize_rel_folder(scope);
        scope == "." || rel == scope || rel.starts_with(&format!("{scope}/"))
    }

    /// Repo-relative path plus absolute path, or an error when it leaves the repo.
    fn resolve(ctx: &ToolContext<'_>, raw: &str) -> Result<(String, PathBuf), String> {
        Self::resolve_in(ctx.workspace_root, raw)
    }

    /// Repo-relative path of `raw` (repo-relative or absolute), `None` when it leaves the
    /// repo, names a secret file or cannot be resolved.
    pub fn repo_rel(workspace_root: &Path, raw: &str) -> Option<String> {
        let (rel, _) = Self::resolve_in(workspace_root, raw).ok()?;
        (!rel.split('/').any(ScopeHelpers::secret_name)).then_some(rel)
    }

    fn resolve_in(workspace_root: &Path, raw: &str) -> Result<(String, PathBuf), String> {
        let candidate = Path::new(raw);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            workspace_root.join(candidate)
        };
        let mut normal = PathBuf::new();
        for part in joined.components() {
            match part {
                Component::ParentDir => {
                    normal.pop();
                }
                Component::CurDir => {}
                other => normal.push(other),
            }
        }
        // Follow symlinks on the deepest part that exists. A link whose target is missing
        // exists too: a write would go through it, so it must resolve or fail here.
        let mut existing = normal.as_path();
        while existing.symlink_metadata().is_err() {
            existing = existing
                .parent()
                .ok_or_else(|| format!("invalid path `{raw}`"))?;
        }
        let canonical = existing
            .canonicalize()
            .map_err(|err| format!("cannot resolve `{raw}`: {err}"))?;
        let rest = normal.strip_prefix(existing).unwrap_or(Path::new(""));
        // `join("")` would add a trailing separator and turn a file into a folder path.
        let real = if rest.as_os_str().is_empty() {
            canonical
        } else {
            canonical.join(rest)
        };
        let rel = real
            .strip_prefix(workspace_root)
            .map_err(|_| format!("`{raw}` is outside the repo"))?;
        let rel = ScopeHelpers::normalize_rel_folder(&rel.to_string_lossy().replace('\\', "/"));
        Ok((rel, real))
    }

    fn str_arg(input: &Value, key: &str) -> Result<String, String> {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("missing string argument `{key}`"))
    }

    fn usize_arg(input: &Value, key: &str) -> Option<usize> {
        input.get(key).and_then(Value::as_u64).map(|n| n as usize)
    }

    pub(in crate::agent) fn cap(text: String) -> String {
        if text.len() <= MAX_OUTPUT_BYTES {
            return text;
        }
        let cut = (0..=MAX_OUTPUT_BYTES)
            .rev()
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(0);
        format!("{}\n[truncated: {} bytes total]", &text[..cut], text.len())
    }

    /// Keeps the end of command output, where errors usually are.
    pub(in crate::agent) fn cap_tail(text: &str) -> String {
        if text.len() <= MAX_OUTPUT_BYTES {
            return text.to_string();
        }
        let start = text.len() - MAX_OUTPUT_BYTES;
        let cut = (start..text.len())
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(start);
        format!(
            "[truncated: showing last {} of {} bytes]\n{}",
            text.len() - cut,
            text.len(),
            &text[cut..]
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("tools-test");
        std::fs::create_dir_all(dir.join("a/src")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(
            dir.join("a/src/lib.rs"),
            "fn one() {}\nfn two() {}\nfn one() {}\n",
        )
        .unwrap();
        std::fs::write(dir.join("b/x.txt"), "x\n").unwrap();
        dir.canonical()
    }

    async fn run(root: &Path, scope: &str, name: &str, input: Value) -> ToolOutcome {
        let ctx = ToolContext {
            workspace_root: root,
            scope,
            thread_id: "t1",
            jobs: None,
        };
        ToolHelpers::execute(&ctx, name, &input, Gate::Check).await
    }

    fn content(outcome: &ToolOutcome) -> (&str, bool) {
        match outcome {
            ToolOutcome::Done { content, is_error } => (content.as_str(), *is_error),
            ToolOutcome::NeedsApproval(a) => panic!("unexpected approval {a:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_write_never_goes_through_a_dangling_link() {
        let root = repo();
        let outside = crate::scope::TestRepo::new("tools-outside").canonical();
        let target = outside.join("new.txt");
        std::os::unix::fs::symlink(&target, root.join("a/link")).unwrap();
        std::os::unix::fs::symlink(outside.join("dir"), root.join("a/dir")).unwrap();
        for path in ["a/link", "a/dir/x.txt"] {
            let input = json!({ "path": path, "content": "x" });
            let out = run(&root, "a", "write_file", input).await;
            let (text, failed) = content(&out);
            assert!(failed && text.contains("cannot resolve"), "{path}: {text}");
        }
        assert!(!target.exists() && !outside.join("dir").exists());
    }

    #[test]
    fn rg_cannot_name_a_program_to_run() {
        for line in [
            "rg --hostname-bin=./x --hyperlink-format=default foo",
            "rg --hostname-bin ./x foo",
            "rg --pre ./x foo",
        ] {
            assert!(!ToolHelpers::plan_allows_line(line), "{line}");
        }
        assert!(ToolHelpers::plan_allows_line("rg foo"));
    }

    #[tokio::test]
    async fn read_anywhere_with_line_numbers_and_window() {
        let root = repo();
        let out = run(&root, "a", "read_file", json!({ "path": "b/x.txt" })).await;
        assert_eq!(
            content(&out),
            (
                "[outside the active scope `a`: read only; its component's rules come with the result when they are not in the prompt]\n     1\tx\n",
                false
            )
        );
        let out = run(
            &root,
            "a",
            "read_file",
            json!({ "path": "a/src/lib.rs", "offset": 2, "limit": 1 }),
        )
        .await;
        assert_eq!(
            content(&out).0,
            "     2\tfn two() {}\n[3 lines total; use offset/limit to read more]\n"
        );
    }

    #[tokio::test]
    async fn large_files_are_read_up_to_the_byte_limit() {
        let root = repo();
        let huge = std::fs::File::create(root.join("a/huge.log")).unwrap();
        huge.set_len(1 << 33).unwrap();
        drop(huge);
        let lines = "line\n".repeat(3_000_000);
        std::fs::write(root.join("a/long.log"), &lines).unwrap();
        let out = run(
            &root,
            ".",
            "read_file",
            json!({ "path": "a/long.log", "limit": 2 }),
        )
        .await;
        let (text, is_error) = content(&out);
        assert!(!is_error && text.starts_with("     1\tline\n"), "{text}");
        assert!(text.contains("only the start was read"), "{text}");
        // Sparse, so it holds NUL lines; the point is that this returns without loading 8 GB.
        let out = run(
            &root,
            ".",
            "read_file",
            json!({ "path": "a/huge.log", "limit": 1 }),
        )
        .await;
        assert!(content(&out).0.contains("only the start was read"));
        std::fs::remove_file(root.join("a/huge.log")).unwrap();
        let edit = json!({ "path": "a/long.log", "old_string": "line", "new_string": "x" });
        let out = run(&root, "a", "edit_file", edit).await;
        assert!(content(&out).0.contains("too large to edit"));
    }

    #[test]
    fn a_write_preview_is_the_diff_and_writes_nothing() {
        let root = repo();
        let lib = root.join("a/src/lib.rs");
        let before = std::fs::read_to_string(&lib).unwrap();
        let edit = json!({ "path": "a/src/lib.rs", "old_string": "fn two() {}", "new_string": "fn 2() {}" });
        let diff = ToolHelpers::preview_write(&root, "edit_file", &edit).unwrap();
        assert!(
            diff.contains("-fn two() {}") && diff.contains("+fn 2() {}"),
            "{diff}"
        );
        assert_eq!(std::fs::read_to_string(&lib).unwrap(), before);
        let new = json!({ "path": "b/new.txt", "content": "hi\n" });
        let diff = ToolHelpers::preview_write(&root, "write_file", &new).unwrap();
        assert!(
            diff.contains("+hi") && !root.join("b/new.txt").exists(),
            "{diff}"
        );
        // A secret file, a path outside the repo and a failing edit show nothing.
        std::fs::write(root.join(".env"), "TOKEN=topsecret\n").unwrap();
        for (tool, input) in [
            ("write_file", json!({ "path": ".env", "content": "x" })),
            ("write_file", json!({ "path": "../x", "content": "x" })),
            (
                "edit_file",
                json!({ "path": "a/src/lib.rs", "old_string": "missing", "new_string": "x" }),
            ),
            ("read_file", json!({ "path": "a/src/lib.rs" })),
        ] {
            assert_eq!(
                ToolHelpers::preview_write(&root, tool, &input),
                None,
                "{input}"
            );
        }
    }

    #[tokio::test]
    async fn read_file_refuses_env_files() {
        let root = repo();
        std::fs::write(root.join(".env"), "TOKEN=topsecret\n").unwrap();
        std::fs::write(root.join("a/.env.local"), "TOKEN=topsecret\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join(".env"), root.join("a/link")).unwrap();
        for path in [
            ".env",
            "a/.env.local",
            #[cfg(unix)]
            "a/link",
        ] {
            let out = run(&root, ".", "read_file", json!({ "path": path })).await;
            let (text, is_error) = content(&out);
            assert!(
                is_error && text.contains("may hold secrets"),
                "{path}: {text}"
            );
            assert!(!text.contains("topsecret"), "{path}: {text}");
        }
    }

    #[tokio::test]
    async fn paths_cannot_escape_the_repo() {
        let root = repo();
        let outside = root.parent().unwrap().join("connor-tools-outside.txt");
        std::fs::write(&outside, "secret").unwrap();
        for path in [
            "../connor-tools-outside.txt",
            "a/../../connor-tools-outside.txt",
            outside.to_str().unwrap(),
        ] {
            let out = run(&root, ".", "read_file", json!({ "path": path })).await;
            let (text, is_error) = content(&out);
            assert!(
                is_error && text.contains("outside the repo"),
                "{path}: {text}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("a/link")).unwrap();
            let out = run(&root, ".", "read_file", json!({ "path": "a/link" })).await;
            assert!(content(&out).0.contains("outside the repo"));
        }
        let _ = std::fs::remove_file(&outside);
        // The link dangles now: a write must not create its target.
        #[cfg(unix)]
        {
            let input = json!({ "path": "a/link", "content": "x" });
            let out = run(&root, ".", "write_file", input).await;
            let (text, is_error) = content(&out);
            assert!(is_error && text.contains("cannot resolve"), "{text}");
            assert!(!outside.exists());
        }
    }

    #[tokio::test]
    async fn writes_inside_scope_run_and_outside_need_approval() {
        let root = repo();
        let out = run(
            &root,
            "a",
            "write_file",
            json!({ "path": "a/new/f.rs", "content": "x" }),
        )
        .await;
        assert_eq!(content(&out), ("wrote a/new/f.rs (+1 -0, 1 bytes)", false));
        assert_eq!(
            std::fs::read_to_string(root.join("a/new/f.rs")).unwrap(),
            "x"
        );
        let out = run(
            &root,
            "a",
            "write_file",
            json!({ "path": "b/x.txt", "content": "y" }),
        )
        .await;
        assert_eq!(
            out,
            ToolOutcome::NeedsApproval(Approval::Write {
                path: "b/x.txt".to_string(),
                reason: "`b/x.txt` is outside the active scope `a`".to_string(),
            })
        );
        assert_eq!(
            std::fs::read_to_string(root.join("b/x.txt")).unwrap(),
            "x\n"
        );
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "a",
            thread_id: "t1",
            jobs: None,
        };
        let approved = ToolHelpers::execute(
            &ctx,
            "write_file",
            &json!({ "path": "b/x.txt", "content": "y" }),
            Gate::Approved,
        )
        .await;
        assert!(!content(&approved).1);
        assert_eq!(std::fs::read_to_string(root.join("b/x.txt")).unwrap(), "y");
    }

    #[tokio::test]
    async fn changing_an_evidence_test_needs_approval_and_names_the_statement() {
        let root = repo();
        std::fs::write(
            root.join("a/.connor.md"),
            "```connor\ncomponent a\nholds \"Two stays\"\n  by a.two\n```\n",
        )
        .unwrap();
        let write = |content: &str| json!({ "path": "a/src/lib.rs", "content": content });
        let out = run(
            &root,
            "a",
            "write_file",
            write("fn one() {}\nfn two() { x() }\n"),
        )
        .await;
        assert!(
            matches!(
                &out,
                ToolOutcome::NeedsApproval(Approval::Write { reason, .. })
                    if reason.contains("Weakens: changes the test that proves \"Two stays\"")
            ),
            "{out:?}"
        );
        let added = "fn one() {}\nfn two() {}\nfn one() {}\nfn three() {}\n";
        let out = run(&root, "a", "write_file", write(added)).await;
        assert!(!matches!(out, ToolOutcome::NeedsApproval(_)), "{out:?}");
    }

    #[tokio::test]
    async fn a_change_to_what_connor_runs_asks_in_auto_and_a_nested_git_folder_is_refused() {
        let root = repo();
        let write = async |path: &str, content: &str| {
            let input = json!({ "path": path, "content": content });
            run(&root, ".", "write_file", input).await
        };
        let auto = crate::agent::PermissionMode::Auto;
        for (content, runs_in_auto) in [
            (r#"{ "title": "A" }"#, true),
            (r#"{ "title": "A", "hooks": [] }"#, true),
            (
                r#"{ "hooks": [{ "event": "stop", "command": ["x"] }] }"#,
                false,
            ),
            (r#"{ "checks": [{ "command": ["x"] }] }"#, false),
            (r#"{ "mcp": { "x": { "command": ["x"] } } }"#, false),
            (r#"{ "scripts": { "setup": "x" } }"#, false),
            (r#"{ "copy": [".env"] }"#, false),
            (r#"{ "hooks": "#, false),
        ] {
            let out = write("a/new/.connor.jsonc", content).await;
            let ToolOutcome::NeedsApproval(approval) = &out else {
                panic!("{content}: {out:?}");
            };
            assert_eq!(auto.allows(approval), runs_in_auto, "{content}");
        }
        let out = write("a/vendor/.git/hooks/pre-commit", "x").await;
        assert!(
            matches!(&out, ToolOutcome::Done { is_error: true, .. }),
            "{out:?}"
        );
    }

    #[tokio::test]
    async fn protected_names_count_in_any_case() {
        let root = repo();
        let write = async |path: &str, content: &str| {
            let input = json!({ "path": path, "content": content });
            run(&root, ".", "write_file", input).await
        };
        let auto = crate::agent::PermissionMode::Auto;
        for (path, runs_in_auto) in [
            (".connor/Settings.local.jsonc", false),
            ("Connor-API.json", false),
            ("a/.Connor.md", true),
            ("a/.Connor.jsonc", true),
        ] {
            let out = write(path, "{}").await;
            let ToolOutcome::NeedsApproval(approval) = &out else {
                panic!("{path}: {out:?}");
            };
            assert_eq!(auto.allows(approval), runs_in_auto, "{path}");
        }
        for (path, content) in [
            (".GIT/config", "x"),
            (".Connor-State/x", "x"),
            ("a/.Connor.jsonc", "{ \"status\": \"approved\" }"),
        ] {
            let out = write(path, content).await;
            assert!(
                matches!(&out, ToolOutcome::Done { is_error: true, .. }),
                "{path}: {out:?}"
            );
        }
    }

    #[tokio::test]
    async fn connor_files_need_approval_and_git_is_denied() {
        let root = repo();
        let out = run(
            &root,
            ".",
            "write_file",
            json!({ "path": "a/.connor.jsonc", "content": "{}" }),
        )
        .await;
        assert!(matches!(
            out,
            ToolOutcome::NeedsApproval(Approval::Write { .. })
        ));
        let out = run(
            &root,
            ".",
            "write_file",
            json!({ "path": "a/.connor.md", "content": "```connor\ncomponent a\n```\n" }),
        )
        .await;
        assert!(matches!(
            out,
            ToolOutcome::NeedsApproval(Approval::Write { reason, .. }) if reason.contains("`.connor.md` defines the component")
        ));
        let ctx = ToolContext {
            workspace_root: &root,
            scope: ".",
            thread_id: "t1",
            jobs: None,
        };
        let out = ToolHelpers::execute(
            &ctx,
            "write_file",
            &json!({ "path": ".git/config", "content": "x" }),
            Gate::Approved,
        )
        .await;
        assert_eq!(content(&out), ("writes to `.git/` are not allowed", true));
        let out = ToolHelpers::execute(
            &ctx,
            "write_file",
            &json!({ "path": ".connor-state/threads/t1.jsonl", "content": "x" }),
            Gate::Approved,
        )
        .await;
        assert_eq!(
            content(&out),
            ("writes to `.connor-state/` are not allowed", true)
        );
        assert!(!root.join(".connor-state").exists());
        // A repo that holds the home folder has the session data inside it.
        let home = crate::scope::TestRepo::home_of(&root).unwrap();
        let sessions = home.join(".connor/repos/r/threads");
        std::fs::create_dir_all(&sessions).unwrap();
        {
            let write = WriteRequest {
                rel: ".connor/repos/r/threads/t.jsonl",
                path: &sessions.join("t.jsonl"),
                proposed: "x",
            };
            let refused = ToolHelpers::write_gate(&ctx, &write, Gate::Approved);
            assert_eq!(
                refused.unwrap_err(),
                "writes to Connor's session data are not allowed"
            );
        }
        let out = ToolHelpers::execute(
            &ctx,
            "write_file",
            &json!({ "path": ".connor-cache/evidence/key", "content": "pass\n" }),
            Gate::Approved,
        )
        .await;
        assert_eq!(
            content(&out),
            ("writes to `.connor-cache/` are not allowed", true)
        );
        assert!(!root.join(".connor-cache/evidence").exists());
        let out = run(
            &root,
            ".",
            "write_file",
            json!({ "path": "connor-api.json", "content": "{}" }),
        )
        .await;
        assert!(matches!(
            out,
            ToolOutcome::NeedsApproval(Approval::Write { reason, .. }) if reason.contains("approved public API")
        ));
        assert!(!root.join("connor-api.json").exists());
    }

    #[tokio::test]
    async fn edit_requires_a_unique_match() {
        let root = repo();
        let edit = |old: &str| json!({ "path": "a/src/lib.rs", "old_string": old, "new_string": "fn 2() {}" });
        let out = run(&root, "a", "edit_file", edit("fn one() {}")).await;
        assert_eq!(
            content(&out),
            (
                "`old_string` occurs 2 times in a/src/lib.rs; add context to make it unique, or set replace_all",
                true
            )
        );
        let out = run(&root, "a", "edit_file", edit("missing")).await;
        assert!(content(&out).1);
        let out = run(&root, "a", "edit_file", edit("fn two() {}")).await;
        assert_eq!(content(&out), ("edited a/src/lib.rs (+1 -1)", false));
        assert_eq!(
            std::fs::read_to_string(root.join("a/src/lib.rs")).unwrap(),
            "fn one() {}\nfn 2() {}\nfn one() {}\n"
        );
    }

    #[tokio::test]
    async fn replace_all_replaces_every_occurrence() {
        let root = repo();
        let input = json!({ "path": "a/src/lib.rs", "old_string": "one", "new_string": "uno", "replace_all": true });
        let out = run(&root, "a", "edit_file", input).await;
        assert_eq!(content(&out), ("edited a/src/lib.rs (+2 -2)", false));
        assert_eq!(
            std::fs::read_to_string(root.join("a/src/lib.rs")).unwrap(),
            "fn uno() {}\nfn two() {}\nfn uno() {}\n"
        );
    }

    #[test]
    fn an_edit_form_of_empty_strings_counts_as_not_given() {
        let one = |old: &str, new: &str| json!({ "old_string": old, "new_string": new });
        let hunks = |mut input: Value, edits: Value| {
            input["edits"] = edits;
            ToolHelpers::edit_hunks(&input)
        };
        let want = Ok(vec![("a".to_string(), "b".to_string())]);
        assert_eq!(hunks(one("", ""), json!([one("a", "b")])), want);
        assert_eq!(hunks(one("a", "b"), json!([])), want);
        assert_eq!(hunks(one("a", "b"), json!([one("", "")])), want);
        assert!(hunks(one("a", "b"), json!([one("c", "d")])).is_err());
        assert!(hunks(one("", ""), json!([])).is_err());
    }

    #[tokio::test]
    async fn edits_apply_in_order_and_all_or_none() {
        let root = repo();
        let lib = root.join("a/src/lib.rs");
        let before = std::fs::read_to_string(&lib).unwrap();
        // The second hunk fails, so the first one is not written either.
        let failing = json!({ "path": "a/src/lib.rs", "edits": [
            { "old_string": "fn two() {}", "new_string": "fn 2() {}" },
            { "old_string": "missing", "new_string": "x" } ] });
        let out = run(&root, "a", "edit_file", failing).await;
        assert_eq!(
            content(&out),
            ("edits[1]: `old_string` not found in a/src/lib.rs", true)
        );
        assert_eq!(std::fs::read_to_string(&lib).unwrap(), before);
        // A later hunk sees what the earlier ones left; a match that is not unique fails.
        let ambiguous = json!({ "path": "a/src/lib.rs", "edits": [
            { "old_string": "fn two() {}", "new_string": "fn 2() {}" },
            { "old_string": "fn one() {}", "new_string": "fn 1() {}" } ] });
        let out = run(&root, "a", "edit_file", ambiguous).await;
        assert!(
            content(&out)
                .0
                .starts_with("edits[1]: `old_string` occurs 2 times")
        );
        assert_eq!(std::fs::read_to_string(&lib).unwrap(), before);
        let ok = json!({ "path": "a/src/lib.rs", "edits": [
            { "old_string": "fn two() {}", "new_string": "fn 2() {}" },
            { "old_string": "fn 2() {}", "new_string": "fn 2() { one() }" },
            { "old_string": "fn one() {}\nfn 2", "new_string": "fn 1() {}\nfn 2" } ] });
        let out = run(&root, "a", "edit_file", ok).await;
        assert_eq!(
            content(&out),
            ("edited a/src/lib.rs (+2 -2, 3 hunks)", false)
        );
        assert_eq!(
            std::fs::read_to_string(&lib).unwrap(),
            "fn 1() {}\nfn 2() { one() }\nfn one() {}\n"
        );
        let both = json!({ "path": "a/src/lib.rs", "old_string": "a", "new_string": "b",
            "edits": [{ "old_string": "a", "new_string": "b" }] });
        assert!(content(&run(&root, "a", "edit_file", both).await).1);
        let empty = json!({ "path": "a/src/lib.rs", "edits": [] });
        assert!(content(&run(&root, "a", "edit_file", empty).await).1);
    }

    #[tokio::test]
    async fn multi_hunk_edits_pass_the_write_gate_once() {
        let root = repo();
        let lib = root.join("a/src/lib.rs");
        let before = std::fs::read_to_string(&lib).unwrap();
        let input = json!({ "path": "a/src/lib.rs", "edits": [
            { "old_string": "fn two() {}", "new_string": "fn 2() {}" },
            { "old_string": "fn 2() {}", "new_string": "fn 3() {}" } ] });
        // Outside the scope: one approval for the whole edit, and nothing written yet.
        let out = run(&root, "b", "edit_file", input.clone()).await;
        assert!(
            matches!(&out, ToolOutcome::NeedsApproval(Approval::Write { path, .. }) if path == "a/src/lib.rs"),
            "{out:?}"
        );
        assert_eq!(std::fs::read_to_string(&lib).unwrap(), before);
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "b",
            thread_id: "t",
            jobs: None,
        };
        let out = ToolHelpers::execute(&ctx, "edit_file", &input, Gate::Approved).await;
        assert_eq!(
            content(&out),
            ("edited a/src/lib.rs (+1 -1, 2 hunks)", false)
        );
        assert_eq!(
            std::fs::read_to_string(&lib).unwrap(),
            "fn one() {}\nfn 3() {}\nfn one() {}\n"
        );
    }

    #[test]
    fn only_reading_tools_run_in_parallel() {
        for name in [
            "read_file",
            "list_dir",
            GLOB_TOOL,
            GREP_TOOL,
            "load_rules",
            SCIP_TOOL,
            WEB_TOOL,
        ] {
            assert!(ToolHelpers::runs_in_parallel(name, &json!({})), "{name}");
        }
        for name in ["write_file", "edit_file", "run_command", "delegate", "todo"] {
            assert!(!ToolHelpers::runs_in_parallel(name, &json!({})), "{name}");
        }
        assert!(!ToolHelpers::runs_in_parallel(
            SCIP_TOOL,
            &json!({ "refresh": true })
        ));
    }

    #[tokio::test]
    async fn a_shell_string_is_never_a_command() {
        // Runs nothing, so it also runs inside the evidence sandbox.
        let root = repo();
        for input in [
            json!({ "argv": "ls -la" }),
            json!({ "argv": [] }),
            json!({}),
        ] {
            let out = run(&root, ".", "run_command", input).await;
            assert_eq!(
                content(&out),
                ("`argv` must be a non-empty array of strings", true)
            );
        }
    }

    #[tokio::test]
    async fn commands_follow_the_allowlist() {
        let root = repo();
        let out = run(&root, ".", "run_command", json!({ "argv": ["ls", "a"] })).await;
        let (text, is_error) = content(&out);
        // Without an OS sandbox (e.g. a CI runner without bubblewrap) a notice comes first.
        assert!(!is_error && text.ends_with("exit 0\nsrc\n"), "{text}");
        let out = run(
            &root,
            ".",
            "run_command",
            json!({ "argv": ["rm", "-rf", "a"] }),
        )
        .await;
        assert!(matches!(
            out,
            ToolOutcome::NeedsApproval(Approval::Command { .. })
        ));
        assert!(root.join("a").exists());
        let out = run(&root, ".", "run_command", json!({ "argv": "ls" })).await;
        assert!(content(&out).1);
    }

    #[test]
    fn allowlist_blocks_writing_flags() {
        let argv = |a: &[&str]| a.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert!(ToolHelpers::allowed(&argv(&[
            "cargo",
            "clippy",
            "--workspace"
        ])));
        assert!(!ToolHelpers::allowed(&argv(&["cargo", "clippy", "--fix"])));
        assert!(!ToolHelpers::allowed(&argv(&[
            "git",
            "diff",
            "--output=/tmp/x"
        ])));
        assert!(!ToolHelpers::allowed(&argv(&["cargo", "fmt"])));
        assert!(!ToolHelpers::allowed(&argv(&["git", "-c", "x=y", "diff"])));
        assert!(!ToolHelpers::allowed(&argv(&["rg", "--pre", "sh", "x"])));
    }

    #[test]
    fn typescript_verify_needs_a_trusted_repo_and_a_sandbox() {
        let argv = |a: &[&str]| a.iter().map(ToString::to_string).collect::<Vec<_>>();
        let tsc = argv(&[
            "npx",
            "--no-install",
            "tsc",
            "--noEmit",
            "-p",
            "apps/frontend",
        ]);
        let vitest = argv(&["vitest", "run", "src/api"]);
        for cmd in [&tsc, &vitest] {
            assert!(ToolHelpers::command_allowed(true, Sandbox::Seatbelt, cmd));
            assert!(ToolHelpers::command_allowed(true, Sandbox::Bubblewrap, cmd));
            assert!(!ToolHelpers::command_allowed(false, Sandbox::Seatbelt, cmd));
            assert!(!ToolHelpers::command_allowed(true, Sandbox::None, cmd));
            // They run repo code, so plan mode refuses them.
            assert!(!ToolHelpers::plan_allowed(cmd));
        }
        // DENIED_FLAGS still apply, and untrusted repos keep their read-only commands.
        let fix = argv(&["eslint", "src", "--fix"]);
        assert!(!ToolHelpers::command_allowed(true, Sandbox::Seatbelt, &fix));
        assert!(ToolHelpers::command_allowed(
            false,
            Sandbox::None,
            &argv(&["ls"])
        ));
        assert!(!ToolHelpers::command_allowed(
            false,
            Sandbox::Seatbelt,
            &argv(&["cargo", "test"])
        ));
    }

    /// A repo outside the temp folder (temp is writable inside the sandbox).
    pub(crate) fn repo_outside_temp(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sandbox-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        dir.canonicalize().unwrap()
    }

    #[tokio::test]
    async fn sandbox_blocks_writes_outside_scope_until_unsandboxed() {
        if Sandbox::detect() == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = repo_outside_temp("tools");
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "a",
            thread_id: "t1",
            jobs: None,
        };
        let run = |target: &str| json!({ "argv": ["touch", target] });
        let inside = ToolHelpers::execute(&ctx, "run_command", &run("a/ok"), Gate::Approved).await;
        assert!(!content(&inside).1, "{inside:?}");
        assert!(root.join("a/ok").exists());
        let outside = ToolHelpers::execute(&ctx, "run_command", &run("b/no"), Gate::Approved).await;
        assert!(
            matches!(
                outside,
                ToolOutcome::NeedsApproval(Approval::Unsandboxed { .. })
            ),
            "{outside:?}"
        );
        assert!(!root.join("b/no").exists());
        let unsandboxed =
            ToolHelpers::execute(&ctx, "run_command", &run("b/no"), Gate::Unsandboxed).await;
        assert!(!content(&unsandboxed).1);
        assert!(root.join("b/no").exists());
    }

    /// A refused secret is neither output nor a request to drop the sandbox.
    #[tokio::test]
    async fn run_command_does_not_return_a_secret_or_offer_to_unsandbox() {
        if Sandbox::detect() == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = repo_outside_temp("tools-secret");
        std::fs::write(root.join(".env"), "MARKER_NOT_A_SECRET").unwrap();
        std::fs::write(root.join("a/code.txt"), "MARKER_IN_CODE").unwrap();
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "a",
            thread_id: "t1",
            jobs: None,
        };
        let input = json!({ "argv": ["grep", "-r", "MARKER", "."] });
        let out = ToolHelpers::execute(&ctx, "run_command", &input, Gate::Approved).await;
        let (text, _) = content(&out);
        assert!(!text.contains("NOT_A_SECRET"), "{out:?}");
        assert!(text.contains("MARKER_IN_CODE"), "{out:?}");
    }

    #[test]
    fn kache_only_gets_its_existing_target_locks() {
        let repo = crate::scope::TestRepo::new("kache-locks");
        let store = repo.canonical();
        let lock = store.join("target-use.lock");
        std::fs::write(&lock, "").unwrap();
        let locks = store.join("target-use.d");
        std::fs::create_dir(&locks).unwrap();
        std::fs::create_dir(store.join("store")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(store.join("store"), store.join("target-use.holders")).unwrap();
        assert_eq!(ToolHelpers::kache_locks(&store), [lock, locks]);
    }

    #[test]
    fn sandbox_can_write_cargo_caches_but_not_cargo_bin_or_config() {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return;
        };
        let root = repo();
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "a",
            thread_id: "t1",
            jobs: None,
        };
        let writable = ToolHelpers::write_policy(&ctx).writable;
        assert!(writable.contains(&home.join(".cargo/registry")));
        assert!(writable.contains(&home.join(".cargo/git")));
        for denied in [".cargo", ".rustup", ".cargo/bin", ".cargo/config.toml"] {
            assert!(!writable.contains(&home.join(denied)), "{denied}");
        }
    }

    #[tokio::test]
    async fn sandboxed_commands_cannot_add_a_component_spec() {
        if Sandbox::detect() == Sandbox::None {
            crate::scope::test_skip::skipped("no OS sandbox");
            return;
        }
        let root = repo_outside_temp("tools-spec");
        std::fs::write(root.join("a/.connor.jsonc"), "{}").unwrap();
        let ctx = ToolContext {
            workspace_root: &root,
            scope: ".",
            thread_id: "t1",
            jobs: None,
        };
        let touch = |target: &str| json!({ "argv": ["touch", target] });
        for target in ["a/.connor.jsonc", "b/.connor.jsonc", "connor-api.json"] {
            let modified = || {
                std::fs::metadata(root.join(target))
                    .ok()
                    .map(|m| m.modified().unwrap())
            };
            let before = modified();
            let out =
                ToolHelpers::execute(&ctx, "run_command", &touch(target), Gate::Approved).await;
            assert!(
                matches!(
                    out,
                    ToolOutcome::NeedsApproval(Approval::Unsandboxed { .. })
                ),
                "{target}: {out:?}"
            );
            assert_eq!(before, modified(), "{target} changed");
        }
    }

    #[tokio::test]
    async fn request_change_files_a_request_for_other_components() {
        let root = repo();
        std::fs::write(root.join(".connor.jsonc"), "{}").unwrap();
        std::fs::write(root.join("a/.connor.jsonc"), "{}").unwrap();
        std::fs::write(root.join("b/.connor.jsonc"), "{}").unwrap();
        let ask = |component: &str| json!({ "component": component, "title": "Add y", "details": "need y" });
        let out = run(&root, "a", "request_change", ask("missing")).await;
        assert!(content(&out).1);
        let out = run(&root, "a", "request_change", ask("a/src")).await;
        assert_eq!(
            content(&out),
            (
                "`a/src` is not a component folder (no `.connor.jsonc`); the component that owns it is `a`",
                true
            )
        );
        let out = run(&root, "a", "request_change", ask("a")).await;
        assert_eq!(
            content(&out),
            (
                "`a` is inside your scope `a`; make the change directly",
                true
            )
        );
        assert!(RequestStore::new(&root).list(None).is_empty());
        let out = run(&root, "a", "request_change", ask("b")).await;
        let (text, is_error) = content(&out);
        assert!(
            !is_error && text.starts_with("filed change request `"),
            "{text}"
        );
        let filed = RequestStore::new(&root).list(None);
        assert_eq!(filed.len(), 1);
        let r = &filed[0];
        assert_eq!(
            (
                r.from_thread.as_str(),
                r.from_scope.as_str(),
                r.component.as_str()
            ),
            ("t1", "a", "b")
        );
        assert_eq!((r.title.as_str(), r.details.as_str()), ("Add y", "need y"));
        assert_eq!(r.status(), crate::agent::RequestStatus::Open);
        assert!(text.contains(&r.id));
        assert!(
            root.join(format!(".connor-state/requests/{}.json", r.id))
                .is_file()
        );
        assert_eq!(
            std::fs::read_to_string(root.join("b/x.txt")).unwrap(),
            "x\n"
        );
    }

    #[test]
    fn denied_writes_outside_scope_suggest_request_change() {
        let write = |path: &str| Approval::Write {
            path: path.to_string(),
            reason: String::new(),
        };
        assert!(ToolHelpers::denied(&write("b/x.txt"), "a").contains("`request_change`"));
        assert_eq!(
            ToolHelpers::denied(&write("a/.connor.jsonc"), "a"),
            "denied by the user"
        );
        let command = Approval::Command {
            argv: vec!["rm".to_string()],
        };
        assert_eq!(ToolHelpers::denied(&command, "a"), "denied by the user");
    }

    #[tokio::test]
    async fn spec_write_approval_says_what_tightens_and_what_weakens() {
        let root = repo();
        std::fs::write(
            root.join("a/.connor.md"),
            "```connor\ncomponent a\nuses b\nnever c\n```\n",
        )
        .unwrap();
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "a",
            thread_id: "t1",
            jobs: None,
        };
        let outcome = ToolHelpers::execute(
            &ctx,
            "edit_file",
            &json!({ "path": "a/.connor.md", "old_string": "never c", "new_string": "uses d\nnever e" }),
            Gate::Check,
        )
        .await;
        let ToolOutcome::NeedsApproval(Approval::Write { reason, .. }) = outcome else {
            panic!("a spec edit needs approval: {outcome:?}");
        };
        assert!(reason.contains("Tightens: adds `never e`"), "{reason}");
        assert!(
            reason.contains("Weakens: adds `uses d`; removes `never c`"),
            "{reason}"
        );
        let outcome = ToolHelpers::execute(
            &ctx,
            "write_file",
            &json!({ "path": "a/.connor.md", "content": "not a spec" }),
            Gate::Check,
        )
        .await;
        assert!(matches!(
            outcome,
            ToolOutcome::NeedsApproval(Approval::Write { reason, .. }) if reason.contains("not a valid spec")
        ));
    }

    #[tokio::test]
    async fn agents_never_change_the_approval_even_when_approved() {
        let root = repo();
        std::fs::write(
            root.join("a/.connor.jsonc"),
            "{ \"title\": \"A\", \"status\": \"draft\" }",
        )
        .unwrap();
        let ctx = ToolContext {
            workspace_root: &root,
            scope: "a",
            thread_id: "t1",
            jobs: None,
        };
        for (old, new) in [
            ("\"status\": \"draft\"", "\"status\": \"approved\""),
            (
                "\"status\": \"draft\"",
                "\"status\": \"draft\", \"factsHash\": \"x\"",
            ),
        ] {
            let outcome = ToolHelpers::execute(
                &ctx,
                "edit_file",
                &json!({ "path": "a/.connor.jsonc", "old_string": old, "new_string": new }),
                Gate::Approved,
            )
            .await;
            let text = format!("{outcome:?}");
            assert!(text.contains("agents cannot change"), "{text}");
        }
        assert!(
            std::fs::read_to_string(root.join("a/.connor.jsonc"))
                .unwrap()
                .contains("\"draft\" }"),
            "unchanged"
        );
        // Other fields still go through the normal approval.
        let outcome = ToolHelpers::execute(
            &ctx,
            "edit_file",
            &json!({ "path": "a/.connor.jsonc", "old_string": "\"A\"", "new_string": "\"A2\"" }),
            Gate::Check,
        )
        .await;
        assert!(matches!(
            outcome,
            ToolOutcome::NeedsApproval(Approval::Write { .. })
        ));
    }

    #[tokio::test]
    async fn connor_check_returns_the_findings_of_one_component() {
        let root = repo();
        std::fs::write(root.join("a/.connor.jsonc"), "{ \"title\": \"A\" }\n").unwrap();
        std::fs::write(
            root.join("b/.connor.jsonc"),
            "{ \"title\": \"B\", \"oneLiner\": \"b\" }\n",
        )
        .unwrap();
        let check = |input: Value| run(&root, "a", CHECK_TOOL, input);
        let out = check(json!({})).await;
        let (text, is_error) = content(&out);
        assert!(!is_error, "{text}");
        assert!(
            text.starts_with("connor check, component `a`: 2 error(s)"),
            "{text}"
        );
        assert!(text.contains("error[C0002] a/.connor.jsonc"), "{text}");
        let out = check(json!({ "component": "b" })).await;
        let (text, _) = content(&out);
        assert!(
            text.starts_with("connor check, component `b`: 0 error(s)"),
            "{text}"
        );
        let out = check(json!({ "component": "b/x.txt" })).await;
        let (text, is_error) = content(&out);
        assert!(is_error, "not a component: {text}");
        assert!(ToolHelpers::plan_refusal(CHECK_TOOL, &json!({})).is_some());
        let call = crate::agent::thread::ToolCall {
            id: "c".into(),
            name: CHECK_TOOL.into(),
            input: json!({}),
        };
        assert!(!crate::agent::TurnGateHelpers::may_change_files(&call));
    }

    #[tokio::test]
    async fn load_rules_returns_child_rules_only() {
        let root = repo();
        std::fs::write(root.join("AGENTS.md"), "root rules").unwrap();
        std::fs::write(root.join("a/AGENTS.md"), "a rules").unwrap();
        std::fs::create_dir_all(root.join("a/src/deep")).unwrap();
        std::fs::write(root.join("a/src/CLAUDE.md"), "src rules").unwrap();
        std::fs::write(root.join("b/AGENTS.md"), "b rules").unwrap();
        let out = run(&root, "a", "load_rules", json!({ "path": "a/src/deep" })).await;
        assert_eq!(content(&out), ("## a/src/CLAUDE.md\nsrc rules\n\n", false));
        let out = run(&root, "a", "load_rules", json!({ "path": "a" })).await;
        assert!(content(&out).0.starts_with("No extra rules for `a`"));
        let out = run(&root, "a", "load_rules", json!({ "path": "b" })).await;
        assert_eq!(
            content(&out).0,
            "[`b` is outside the active scope `a`; these rules apply to that folder only]\n## b/AGENTS.md\nb rules\n\n"
        );
        let out = run(&root, "a", "load_rules", json!({ "path": "a/src/lib.rs" })).await;
        assert!(content(&out).1);
    }

    /// Set when this test binary runs [`provider_keys_inner`] as a child.
    const KEYS_ENV: &str = "CONNOR_PROVIDER_KEYS_TEST";

    /// #732: a provider key in Connor's real environment reaches neither `run_command`
    /// (sandboxed or not) nor a hook. The keys are set on a child run of this test
    /// binary, since a test may not change its own process's environment.
    #[test]
    fn provider_keys_never_reach_commands_or_hooks() {
        if std::env::var(KEYS_ENV).is_ok() {
            return;
        }
        let dir = repo();
        let providers = dir.join("providers.jsonc");
        std::fs::write(
            &providers,
            r#"{ "instances": { "work": { "driver": "openrouter-api", "keyEnv": "OPENROUTER_WORK_KEY" } } }"#,
        )
        .unwrap();
        let name = "agent::toolbox::tools::tests::provider_keys_inner";
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--nocapture", "--test-threads=1"])
            .env(KEYS_ENV, dir.display().to_string())
            .env(crate::llm::PROVIDERS_FILE_ENV, &providers)
            .env("ANTHROPIC_API_KEY", "anthropic-k")
            .env("OPENAI_API_KEY", "openai-k")
            .env("OPENROUTER_API_KEY", "openrouter-k")
            .env("OPENROUTER_WORK_KEY", "work-k")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("provider_keys_inner ... ok"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn provider_keys_inner() {
        let Ok(root) = std::env::var(KEYS_ENV) else {
            return;
        };
        let root = PathBuf::from(root);
        // As the CLI does before any child starts.
        crate::llm::ProviderKeys::protect();
        assert_eq!(std::env::var("ANTHROPIC_API_KEY").unwrap(), "anthropic-k");
        let script = "echo ${ANTHROPIC_API_KEY-none} ${OPENAI_API_KEY-none} ${OPENROUTER_API_KEY-none} ${OPENROUTER_WORK_KEY-none} ${PATH:+path}";
        let seen = "none none none none path";
        let input = json!({ "argv": ["sh", "-c", script] });
        let ctx = ToolContext {
            workspace_root: &root,
            scope: ".",
            thread_id: "t1",
            jobs: None,
        };
        for gate in [Gate::Approved, Gate::Unsandboxed] {
            let out = ToolHelpers::execute(&ctx, "run_command", &input, gate).await;
            if let ToolOutcome::NeedsApproval(Approval::Unsandboxed { output, .. }) = &out {
                // `connor check --evidence` runs this test inside the OS sandbox already, and
                // a sandbox cannot start inside it. The env is the same either way: the
                // sandbox only wraps the argv, and `ProcessHelpers` scrubs every child.
                assert!(
                    gate == Gate::Approved
                        && (output.contains("sandbox_apply") || output.contains("bwrap")),
                    "{output}"
                );
                continue;
            }
            let (text, is_error) = content(&out);
            assert!(
                !is_error && text.ends_with(&format!("exit 0\n{seen}\n")),
                "{text}"
            );
        }
    }

    /// `web_fetch` checks its arguments before it touches the network.
    #[tokio::test]
    async fn web_fetch_checks_its_arguments_first() {
        let root = repo();
        let ctx = ToolContext {
            workspace_root: &root,
            scope: ".",
            thread_id: "t1",
            jobs: None,
        };
        let out = ToolHelpers::execute(&ctx, WEB_TOOL, &json!({}), Gate::Check).await;
        assert_eq!(content(&out), ("`url` must be a non-empty string", true));
        let out = ToolHelpers::execute(
            &ctx,
            WEB_TOOL,
            &json!({ "url": "https://example.com", "format": "pdf" }),
            Gate::Check,
        )
        .await;
        assert_eq!(
            content(&out),
            ("`format` must be `markdown` or `text`, not `pdf`", true)
        );
        let out = ToolHelpers::execute(
            &ctx,
            WEB_TOOL,
            &json!({ "url": "ftp://example.com/x" }),
            Gate::Check,
        )
        .await;
        let (text, is_error) = content(&out);
        assert!(
            is_error && text.contains("web_fetch reads `http` and `https` pages only"),
            "{text}"
        );
    }
}
