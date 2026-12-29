//! Executable hooks configured in `.connor.jsonc` `hooks`.
//!
//! Protocol: the hook's argv runs from the repo root (no shell) with the event as JSON on
//! stdin. Exit 0 = continue; stdout may be a JSON object `{"decision":"block","reason":…}`
//! or `{"context":…}`, or plain text used as context. Exit 2 = block, stderr is the reason.
//! Any other exit, a timeout, or a spawn error is reported and never blocks (fail-open).
//!
//! `permission_request` hooks answer `{"decision":"allow"}` or `"deny"`; a hook that says
//! nothing, or fails, leaves the question to the user. Any deny wins. Only a hook in the
//! user's own settings (`~/.connor/settings.jsonc` `hooks`) can allow: a cloned repo cannot
//! approve its own commands. Those hooks run in every repo, from the folder of that file, so
//! that a relative path in them never names a file of the repo.
//!
//! The last result of each hook (by event, command and tools filter) is kept in memory for
//! `/hooks`; it covers the runs of this process only.

use crate::text::{Clip, Limit, TextHelpers};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::agent::{AgentEvent, AgentThread, Approval};
use crate::config::LayeredSettings;
use crate::process::{ProcessError, ProcessHelpers, ProcessRequest};
use crate::scope::{HookEntry, HookEvent, META_FILE, RepoTrust, ScopeHelpers};

const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// `session_end` hooks keep the user waiting when Connor stops.
const END_TIMEOUT_SECS: u64 = 5;
/// The key of the user's own hooks in the settings files.
const HOOKS_KEY: &str = "hooks";
const MAX_TEXT_BYTES: usize = 10_000;
/// Output read from a hook per stream. Larger than the text kept: stdout must stay valid JSON.
const MAX_HOOK_OUTPUT_BYTES: usize = 1_000_000;
/// Characters of a hook's reason or context kept for `/hooks`.
const LAST_TEXT_CHARS: usize = 200;

/// A hook's identity for its last result: event, argv and tools filter.
type HookKey = (&'static str, Vec<String>, Vec<String>);

/// The last result of each hook run in this process.
static LAST_RUNS: LazyLock<Mutex<HashMap<HookKey, HookRun>>> = LazyLock::new(Default::default);

/// A thread whose `session_start` ran in this process, for its `session_end`.
struct Session {
    root: PathBuf,
    scope: String,
    payload: Value,
}

/// By root and thread id.
static SESSIONS: Mutex<BTreeMap<(PathBuf, String), Session>> = Mutex::new(BTreeMap::new());

/// Tests: the user's own hooks for a repo root.
#[cfg(test)]
pub(crate) static USER_HOOKS: LazyLock<Mutex<HashMap<PathBuf, Vec<HookEntry>>>> =
    LazyLock::new(Default::default);

/// How a hook run ended, for `/hooks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookResult {
    /// It blocked the prompt, the tool call or the turn end.
    Blocked,
    /// It allowed a permission request.
    Allowed,
    /// It continued and added context.
    Context,
    /// It could not decide (crash, timeout, missing program); the loop continued.
    Failed,
    /// It continued without context.
    Ok,
}

/// The last run of one hook in this process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookRun {
    pub result: HookResult,
    pub at_ms: u64,
    /// The first line of the reason or context, cut to 200 characters; empty for `ok`.
    pub text: String,
}

/// One configured hook of a thread and its last result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookView {
    /// The folder whose `.connor.jsonc` lists it (`.` = the repo root), or the user's
    /// settings file.
    pub folder: String,
    pub event: HookEvent,
    pub command: Vec<String>,
    /// Only these tools (`pre_tool` / `post_tool`); empty = all.
    pub tools: Vec<String>,
    pub timeout_secs: u64,
    /// `None` = it has not run in this process.
    pub last: Option<HookRun>,
}

/// What a hook decided.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookOutcome {
    Continue {
        context: Option<String>,
    },
    Block {
        reason: String,
    },
    /// `permission_request` only.
    Allow,
    /// The hook could not decide (crash, timeout, missing program). The loop continues.
    Failed {
        reason: String,
    },
}

/// A request the user is about to be asked, for the `permission_request` hooks.
pub struct PermissionAsk<'a> {
    pub workspace_root: &'a Path,
    pub hooks: &'a [HookEntry],
    /// The tool's name, for the `tools` filter.
    pub tool: &'a str,
    /// From [`HookHelpers::payload`].
    pub payload: Value,
    pub approval: &'a Approval,
    /// `false` = Connor asks the user for this whatever a hook says.
    pub can_allow: bool,
}

/// What the `permission_request` hooks decided together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionAnswer {
    Allow,
    Deny(String),
    /// No hook decided: ask the user.
    Ask,
}

pub struct HookHelpers;

impl HookHelpers {
    /// The user's own hooks, then those from every `.connor.jsonc` on the path root →
    /// `scope`, in that order. A `.connor.jsonc` that fails to parse contributes no hooks and a warning (`connor check` reports it).
    pub fn collect(workspace_root: &Path, scope: &str) -> (Vec<HookEntry>, Vec<String>) {
        let (sourced, warnings) = Self::collect_sourced(workspace_root, scope);
        (
            sourced.into_iter().map(|(_, hook)| hook).collect(),
            warnings,
        )
    }

    /// The hooks of [`Self::collect`] with their folder and their last result in this
    /// process (`/hooks`).
    pub fn list(workspace_root: &Path, scope: &str) -> (Vec<HookView>, Vec<String>) {
        let (sourced, warnings) = Self::collect_sourced(workspace_root, scope);
        let last = LAST_RUNS.lock().unwrap_or_else(PoisonError::into_inner);
        let views = sourced
            .into_iter()
            .map(|(folder, hook)| {
                let run = last.get(&Self::key(&hook)).cloned();
                let HookEntry {
                    event,
                    command,
                    tools,
                    timeout_secs,
                    home: _,
                } = hook;
                HookView {
                    folder,
                    event,
                    command,
                    tools,
                    timeout_secs: timeout_secs.unwrap_or(Self::default_timeout(event)),
                    last: run,
                }
            })
            .collect();
        (views, warnings)
    }

    fn collect_sourced(
        workspace_root: &Path,
        scope: &str,
    ) -> (Vec<(String, HookEntry)>, Vec<String>) {
        let (mut hooks, mut warnings) = Self::user_hooks(workspace_root);
        if !RepoTrust::is_trusted(workspace_root) {
            warnings.push(format!(
                "hooks not run: {}",
                RepoTrust::refusal(workspace_root)
            ));
            return (hooks, warnings);
        }
        for folder in ScopeHelpers::folder_chain(scope) {
            match ScopeHelpers::read_connor_meta(workspace_root, &folder) {
                Ok(Some(meta)) => {
                    hooks.extend(meta.hooks.into_iter().map(|h| (folder.clone(), h)));
                }
                Ok(None) => {}
                Err(err) => {
                    warnings.push(format!("hooks in `{folder}/{META_FILE}` ignored: {err}"));
                }
            }
        }
        (hooks, warnings)
    }

    /// The user's own hooks (`workspace_root` picks those of a test).
    #[cfg_attr(not(test), expect(unused_variables, reason = "tests only"))]
    fn user_hooks(workspace_root: &Path) -> (Vec<(String, HookEntry)>, Vec<String>) {
        #[cfg(test)]
        if let Some(hooks) = USER_HOOKS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(workspace_root)
        {
            let own = hooks.iter().map(|h| ("user".to_string(), h.clone()));
            return (own.collect(), Vec::new());
        }
        LayeredSettings::global().map_or_default(Self::own_hooks)
    }

    /// `hooks` of the managed and the user settings file. An entry that cannot be read is
    /// left out with a warning.
    fn own_hooks(settings: &LayeredSettings) -> (Vec<(String, HookEntry)>, Vec<String>) {
        let mut hooks = Vec::new();
        let mut warnings = Vec::new();
        for (file, value) in settings.own_values(HOOKS_KEY) {
            let shown = file.display().to_string();
            let Value::Array(entries) = value else {
                warnings.push(format!("`{HOOKS_KEY}` in {shown} ignored: not a list"));
                continue;
            };
            for entry in entries {
                match serde_json::from_value::<HookEntry>(entry) {
                    Ok(mut hook) => {
                        hook.home = file.parent().map(Path::to_path_buf);
                        hooks.push((shown.clone(), hook));
                    }
                    Err(err) => warnings.push(format!("a hook in {shown} ignored: {err}")),
                }
            }
        }
        (hooks, warnings)
    }

    fn default_timeout(event: HookEvent) -> u64 {
        if event == HookEvent::SessionEnd {
            END_TIMEOUT_SECS
        } else {
            DEFAULT_TIMEOUT_SECS
        }
    }

    /// What every hook gets on stdin, with the fields of `extra`.
    pub fn payload(workspace_root: &Path, thread: &AgentThread, extra: Value) -> Value {
        let mut payload = json!({
            "threadId": thread.id,
            "scope": thread.scope,
            "goal": thread.goal,
            "root": workspace_root,
        });
        if let (Some(map), Value::Object(extra)) = (payload.as_object_mut(), extra) {
            map.extend(extra);
        }
        payload
    }

    /// The line the user sees about a hook run.
    pub(in crate::agent) fn event(hook: &HookEntry, outcome: &str, text: String) -> AgentEvent {
        AgentEvent::Hook {
            event: hook.event,
            command: hook.command.join(" "),
            outcome: outcome.to_string(),
            text: (!text.is_empty()).then_some(text),
        }
    }

    // ----- permission requests -----

    /// Asks the `permission_request` hooks in order; the first deny ends it. The events
    /// say what each hook decided, also when its answer does not count.
    pub async fn permission(ask: PermissionAsk<'_>) -> (PermissionAnswer, Vec<AgentEvent>) {
        let PermissionAsk {
            workspace_root,
            hooks,
            tool,
            mut payload,
            approval,
            can_allow,
        } = ask;
        if let Some(map) = payload.as_object_mut() {
            map.insert("approval".to_string(), json!(approval));
            map.insert("canAllow".to_string(), json!(can_allow));
        }
        let mut answer = PermissionAnswer::Ask;
        let mut events = Vec::new();
        for hook in Self::matching(hooks, HookEvent::PermissionRequest, Some(tool)) {
            match Self::run(workspace_root, hook, &payload).await {
                HookOutcome::Continue { .. } => {}
                HookOutcome::Block { reason } => {
                    events.push(Self::event(hook, "deny", reason.clone()));
                    return (PermissionAnswer::Deny(reason), events);
                }
                HookOutcome::Failed { reason } => events.push(Self::event(hook, "failed", reason)),
                HookOutcome::Allow if hook.home.is_none() => events.push(Self::event(
                    hook,
                    "cannot allow",
                    "only a hook in your own ~/.connor/settings.jsonc can".to_string(),
                )),
                HookOutcome::Allow if !can_allow => events.push(Self::event(
                    hook,
                    "cannot allow",
                    "Connor always asks you for this".to_string(),
                )),
                HookOutcome::Allow => {
                    events.push(Self::event(hook, "allow", String::new()));
                    answer = PermissionAnswer::Allow;
                }
            }
        }
        (answer, events)
    }

    /// Tells the `notification` hooks that the thread waits for the user. In the
    /// background: the user can answer while they run. `/hooks` shows how they ended.
    pub fn notify(
        workspace_root: &Path,
        hooks: &[HookEntry],
        (mut payload, approval): (Value, &Approval),
    ) {
        let told: Vec<HookEntry> = Self::matching(hooks, HookEvent::Notification, None)
            .into_iter()
            .cloned()
            .collect();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if told.is_empty() {
            return;
        }
        let reason = match approval {
            Approval::Question { .. } => "question",
            Approval::TurnGate { .. } => "turn_gate",
            _ => "permission",
        };
        if let Some(map) = payload.as_object_mut() {
            map.insert("reason".to_string(), json!(reason));
            map.insert("approval".to_string(), json!(approval));
        }
        let root = workspace_root.to_path_buf();
        runtime.spawn(async move {
            for hook in &told {
                Self::run(&root, hook, &payload).await;
            }
        });
    }

    // ----- sessions -----

    /// Notes that `thread` works in this process; `false` = it was noted before.
    pub(in crate::agent) fn begin_session(workspace_root: &Path, thread: &AgentThread) -> bool {
        let session = Session {
            root: workspace_root.to_path_buf(),
            scope: thread.scope.clone(),
            payload: Self::payload(workspace_root, thread, Value::Null),
        };
        let mut sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .insert((workspace_root.to_path_buf(), thread.id.clone()), session)
            .is_none()
    }

    /// Takes back [`Self::begin_session`]: its `session_start` hooks were cancelled.
    pub(in crate::agent) fn forget_session(workspace_root: &Path, thread_id: &str) {
        let mut sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
        sessions.remove(&(workspace_root.to_path_buf(), thread_id.to_string()));
    }

    /// Runs the `session_end` hooks of one thread in the background; nothing when the
    /// thread did not work in this process.
    pub fn end_session(runtime: &tokio::runtime::Handle, thread_id: &str, reason: &'static str) {
        let mut sessions = SESSIONS.lock().unwrap_or_else(PoisonError::into_inner);
        let ended = sessions.extract_if(.., |(_, id), _| id == thread_id);
        for (_, session) in ended {
            runtime.spawn(Self::run_end(session, reason));
        }
    }

    /// Connor stops: runs the `session_end` hooks of every thread that worked in this
    /// process, at the same time.
    pub async fn end_all_sessions() {
        let sessions =
            std::mem::take(&mut *SESSIONS.lock().unwrap_or_else(PoisonError::into_inner));
        let ends = sessions
            .into_values()
            .map(|session| Self::run_end(session, "exit"));
        futures_util::future::join_all(ends).await;
    }

    async fn run_end(session: Session, reason: &'static str) {
        let Session {
            root,
            scope,
            mut payload,
        } = session;
        let (hooks, _) = Self::collect(&root, &scope);
        if let Some(map) = payload.as_object_mut() {
            map.insert("reason".to_string(), json!(reason));
        }
        for hook in Self::matching(&hooks, HookEvent::SessionEnd, None) {
            Self::run(&root, hook, &payload).await;
        }
    }

    /// Runs one hook and keeps its result for `/hooks`. `payload` is a JSON object;
    /// `"event"` is added to it.
    pub async fn run(workspace_root: &Path, hook: &HookEntry, payload: &Value) -> HookOutcome {
        let mut outcome = Self::run_once(workspace_root, hook, payload).await;
        if let HookOutcome::Block { reason } = &outcome
            && !hook.event.can_block()
        {
            let event = hook.event.as_str();
            let reason = format!("a {event} hook cannot block: {reason}");
            outcome = HookOutcome::Failed { reason };
        }
        Self::remember(hook, &outcome);
        outcome
    }

    fn key(hook: &HookEntry) -> HookKey {
        (
            hook.event.as_str(),
            hook.command.clone(),
            hook.tools.clone(),
        )
    }

    fn remember(hook: &HookEntry, outcome: &HookOutcome) {
        let (result, text) = match outcome {
            HookOutcome::Continue { context: None } => (HookResult::Ok, ""),
            HookOutcome::Continue {
                context: Some(context),
            } => (HookResult::Context, context.as_str()),
            HookOutcome::Block { reason } => (HookResult::Blocked, reason.as_str()),
            HookOutcome::Allow => (HookResult::Allowed, ""),
            HookOutcome::Failed { reason } => (HookResult::Failed, reason.as_str()),
        };
        let run = HookRun {
            result,
            at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            text: Self::short(text),
        };
        LAST_RUNS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(Self::key(hook), run);
    }

    /// The first non-blank line, cut to [`LAST_TEXT_CHARS`]; `…` marks a cut.
    fn short(text: &str) -> String {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = lines.next().unwrap_or_default();
        let mut short: String = first.chars().take(LAST_TEXT_CHARS).collect();
        if first.chars().count() > LAST_TEXT_CHARS || lines.next().is_some() {
            short.push('…');
        }
        short
    }

    async fn run_once(workspace_root: &Path, hook: &HookEntry, payload: &Value) -> HookOutcome {
        if hook.command.is_empty() {
            return HookOutcome::Failed {
                reason: "hook has an empty command".to_string(),
            };
        }
        let label = hook.command.join(" ");
        let mut input = payload.clone();
        if let Some(map) = input.as_object_mut() {
            map.insert(
                "event".to_string(),
                serde_json::to_value(hook.event).unwrap_or(Value::Null),
            );
        }
        let secs = hook.timeout_secs;
        let timeout = Duration::from_secs(secs.unwrap_or(Self::default_timeout(hook.event)));
        let run = ProcessHelpers::run(ProcessRequest {
            argv: &hook.command,
            cwd: hook.home.as_deref().unwrap_or(workspace_root),
            stdin: Some(input.to_string().into_bytes()),
            env: &[],
            timeout,
            max_stream_bytes: MAX_HOOK_OUTPUT_BYTES,
        });
        let output = match run.await {
            Ok(output) => output,
            Err(ProcessError::Spawn { source }) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` could not start: {source}"),
                };
            }
            Err(ProcessError::Wait { source }) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` failed: {source}"),
                };
            }
            Err(ProcessError::TimedOut) => {
                return HookOutcome::Failed {
                    reason: format!("hook `{label}` timed out after {}s", timeout.as_secs()),
                };
            }
        };
        let stdout = Self::cap(String::from_utf8_lossy(&output.stdout).trim());
        let stderr = Self::cap(String::from_utf8_lossy(&output.stderr).trim());
        match output.status.code() {
            Some(0) => Self::parse_stdout(&stdout, hook.event),
            Some(2) => HookOutcome::Block {
                reason: if stderr.is_empty() {
                    format!("blocked by hook `{label}`")
                } else {
                    stderr
                },
            },
            code => HookOutcome::Failed {
                reason: format!(
                    "hook `{label}` exited {}: {stderr}",
                    code.map_or("by signal".to_string(), |c| c.to_string())
                ),
            },
        }
    }

    /// Hooks for `event`; for tool events, only those whose `tools` filter matches `tool`.
    pub fn matching<'a>(
        hooks: &'a [HookEntry],
        event: HookEvent,
        tool: Option<&str>,
    ) -> Vec<&'a HookEntry> {
        hooks
            .iter()
            .filter(|h| h.event == event)
            .filter(|h| h.tools.is_empty() || tool.is_some_and(|t| h.tools.iter().any(|x| x == t)))
            .collect()
    }

    fn parse_stdout(stdout: &str, event: HookEvent) -> HookOutcome {
        if stdout.is_empty() {
            return HookOutcome::Continue { context: None };
        }
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(stdout) else {
            return HookOutcome::Continue {
                context: Some(stdout.to_string()),
            };
        };
        let text = |key: &str| map.get(key).and_then(Value::as_str).map(str::to_string);
        match text("decision").as_deref() {
            Some("block" | "deny") => {
                return HookOutcome::Block {
                    reason: text("reason").unwrap_or_else(|| "blocked by hook".to_string()),
                };
            }
            Some("allow") if event == HookEvent::PermissionRequest => return HookOutcome::Allow,
            _ => {}
        }
        HookOutcome::Continue {
            context: text("context").filter(|c| !c.trim().is_empty()),
        }
    }

    fn cap(text: &str) -> String {
        TextHelpers::clip(Clip {
            text,
            limit: Limit::Bytes(MAX_TEXT_BYTES),
            mark: "… [truncated]",
        })
    }
}

#[cfg(test)]
mod tests;
