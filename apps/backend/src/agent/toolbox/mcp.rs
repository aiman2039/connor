//! MCP servers as tool sources.
//!
//! Each server in `.connor.jsonc` `mcp` (root → thread scope; a deeper folder replaces a
//! server of the same name) runs as a stdio child process (argv, no shell) from the
//! thread's root. Its tools go to the model as `mcp__<server>__<tool>`. Every call needs
//! the user's approval. Started servers stay up per thread while the thread is in use; a
//! changed config restarts the server, a removed one stops it. Deleting or archiving the
//! thread stops its servers, and a thread idle for [`IDLE_AFTER`] loses them at the next
//! run of any thread (its own next run starts them again). A server that does not start
//! becomes a notice; the run continues without it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock, ResourceContents, Tool};
use rmcp::service::RunningService;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt};
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncReadExt;

use super::tools::{Approval, Gate, ToolHelpers, ToolOutcome};
use crate::config::{LayeredSettings, MCP_PASS_KEYS, McpPassKeys};
use crate::llm::{ProviderInstances, ProviderKeys, ToolSpec};
use crate::scope::{META_FILE, McpServerConfig, RepoTrust, ScopeHelpers};

/// Prefix of every MCP tool name the model sees.
const MCP_PREFIX: &str = "mcp__";
const START_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_mins(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// Time for all servers to end when Connor stops; then they are killed.
const EXIT_TIMEOUT: Duration = Duration::from_secs(1);
/// A thread with no run for this long gives up its servers.
const IDLE_AFTER: Duration = Duration::from_mins(30);
/// The strictest tool-name limit of the model APIs.
const MAX_TOOL_NAME: usize = 64;
/// Bytes of server stderr kept for a start failure message.
const STDERR_TAIL: usize = 2_000;

type Client = RunningService<RoleClient, ()>;

/// Started servers of one thread, by server name.
type ThreadServers = Arc<tokio::sync::Mutex<BTreeMap<String, Arc<McpServer>>>>;

/// A thread's servers and when a run last asked for them.
struct ThreadEntry {
    servers: ThreadServers,
    last_used: Instant,
}

/// Started servers per (thread root, thread id).
static STARTED: LazyLock<Mutex<HashMap<(PathBuf, String), ThreadEntry>>> =
    LazyLock::new(Default::default);

/// (thread root, thread id, server name).
type ServerKey = (PathBuf, String, String);

/// The last start failure per server of a thread, for `/mcp`. A successful start
/// removes it.
static START_ERRORS: LazyLock<Mutex<HashMap<ServerKey, String>>> = LazyLock::new(Default::default);

/// One running MCP server and the tools it gives to the model.
struct McpServer {
    _group: crate::scope::GroupKiller,
    config: McpServerConfig,
    client: Client,
    tools: Vec<Tool>,
}

/// Where one exposed tool name goes.
struct McpTarget {
    server_name: String,
    tool: String,
    server: Arc<McpServer>,
}

/// Which thread to start the servers for.
pub struct McpStart<'a> {
    /// The thread's root (its worktree, or the repo root).
    pub workspace_root: &'a Path,
    pub thread_id: &'a str,
    pub scope: &'a str,
}

/// Whether a configured MCP server runs for a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum McpState {
    Running {
        /// The tools it gives to the model (after the `tools` allowlist).
        tools: Vec<String>,
    },
    /// A run (or `/mcp restart`) is starting the thread's servers now.
    Starting,
    /// Not started yet: servers start with the thread's first run in this process.
    Stopped,
    /// It did not start, or it exited.
    Failed {
        /// Why: the start error with the end of its stderr.
        error: String,
    },
}

impl McpState {
    /// The state's name, as shown in the TUI.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running { .. } => "running",
            Self::Starting => "starting",
            Self::Stopped => "stopped",
            Self::Failed { .. } => "failed",
        }
    }
}

/// One configured MCP server of a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct McpServerState {
    pub name: String,
    #[serde(flatten)]
    pub state: McpState,
    /// Program and arguments from `.connor.jsonc`.
    pub command: Vec<String>,
    /// The `tools` allowlist from `.connor.jsonc`; `None` = all tools.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed: Option<Vec<String>>,
}

/// The MCP tools of one thread for one run.
#[derive(Default)]
pub struct McpTools {
    specs: Vec<ToolSpec>,
    targets: HashMap<String, McpTarget>,
}

impl McpTools {
    /// Starts (or reuses) the configured servers and lists their tools. Returns notices
    /// for servers that are not available.
    pub async fn start(input: McpStart<'_>) -> (Self, Vec<String>) {
        let McpStart {
            workspace_root,
            thread_id,
            scope,
        } = input;
        Self::reap_idle(IDLE_AFTER);
        let (configs, mut notices) = Self::collect(workspace_root, scope);
        let Some(entry) = Self::thread_entry(workspace_root, thread_id, !configs.is_empty()) else {
            return (Self::default(), notices);
        };
        let mut started = entry.lock().await;
        Self::stop_unused(&mut started, &configs).await;
        for (name, config) in configs {
            if started
                .get(&name)
                .is_some_and(|s| s.config == config && s.is_alive())
            {
                continue;
            }
            if let Some(old) = started.remove(&name) {
                old.stop().await;
            }
            match Self::start_one(workspace_root, thread_id, &name, &config).await {
                Ok(server) => {
                    started.insert(name, server);
                }
                Err(reason) => {
                    notices.push(format!("MCP server `{name}` is not available: {reason}"));
                }
            }
        }
        let tools = Self::expose(&started, &mut notices);
        (tools, notices)
    }

    /// Stops the thread's server `name` (if it runs) and starts it again from the current
    /// config. A run in progress keeps the old connection until it ends.
    pub async fn restart(input: McpStart<'_>, name: &str) -> Result<McpServerState, String> {
        let McpStart {
            workspace_root,
            thread_id,
            scope,
        } = input;
        let (configs, _) = Self::collect(workspace_root, scope);
        let config = configs.get(name).cloned().ok_or_else(|| {
            let known: Vec<&str> = configs.keys().map(String::as_str).collect();
            if known.is_empty() {
                "no MCP server is configured for this thread".to_string()
            } else {
                format!(
                    "no MCP server `{name}` for this thread (configured: {})",
                    known.join(", ")
                )
            }
        })?;
        let entry = Self::thread_entry(workspace_root, thread_id, true)
            .ok_or("cannot keep the server for this thread")?;
        let mut started = entry.lock().await;
        if let Some(old) = started.remove(name) {
            old.stop().await;
        }
        if let Ok(server) = Self::start_one(workspace_root, thread_id, name, &config).await {
            started.insert(name.to_string(), server);
        }
        let error = Self::start_error(workspace_root, thread_id, name);
        Ok(Self::state_of(name, &config, Some(&started), error))
    }

    /// Stops the thread's servers. Dropping a client ends its child process on the
    /// runtime, so this works from any thread. A run still holding a server keeps it until
    /// the run ends.
    pub fn stop_thread(thread_id: &str) {
        let stopped = Self::take_entries(|(_, id), _| id == thread_id);
        START_ERRORS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(_, id, _), _| id != thread_id);
        drop(stopped);
    }

    /// Connor stops: closes every server, all at the same time, and kills those that do not
    /// end within [`EXIT_TIMEOUT`]. Call it on the runtime, before the process groups end.
    pub async fn stop_all() {
        Self::stop_all_where(|_| true).await;
    }

    /// `stop_all` for the threads `thread_id` accepts, as in `reap_idle_where`.
    async fn stop_all_where(thread_id: impl Fn(&str) -> bool) {
        let entries = Self::take_entries(|(_, id), _| thread_id(id));
        let stops = entries.into_iter().map(async |entry| {
            let servers = std::mem::take(&mut *entry.servers.lock().await);
            let stops = servers.into_values().map(McpServer::stop);
            futures_util::future::join_all(stops).await;
        });
        let all = futures_util::future::join_all(stops);
        let _ = tokio::time::timeout(EXIT_TIMEOUT, all).await;
    }

    /// Stops the servers of threads with no run for `idle_after`.
    fn reap_idle(idle_after: Duration) {
        Self::reap_idle_where(idle_after, |_| true);
    }

    /// `reap_idle` for the threads `thread_id` accepts. Tests reap only their own
    /// thread, so they do not stop servers of tests running beside them.
    fn reap_idle_where(idle_after: Duration, thread_id: impl Fn(&str) -> bool) {
        let reaped = Self::take_entries(|(_, id), entry| {
            thread_id(id)
                && entry.last_used.elapsed() >= idle_after
                && !Self::in_use(&entry.servers)
        });
        drop(reaped);
    }

    /// Whether a run or another caller holds the thread's servers now.
    fn in_use(servers: &ThreadServers) -> bool {
        servers.try_lock().map_or(true, |started| {
            started.values().any(|s| Arc::strong_count(s) > 1)
        })
    }

    /// Removes the matching entries. The caller drops them after the lock is released.
    fn take_entries(
        matches: impl Fn(&(PathBuf, String), &ThreadEntry) -> bool,
    ) -> Vec<ThreadEntry> {
        let mut all = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
        let keys: Vec<(PathBuf, String)> = all
            .iter()
            .filter(|(key, entry)| matches(key, entry))
            .map(|(key, _)| key.clone())
            .collect();
        keys.iter().filter_map(|key| all.remove(key)).collect()
    }

    /// Starts one server and records (or clears) its start error for `/mcp`.
    async fn start_one(
        workspace_root: &Path,
        thread_id: &str,
        name: &str,
        config: &McpServerConfig,
    ) -> Result<Arc<McpServer>, String> {
        let key = (
            workspace_root.to_path_buf(),
            thread_id.to_string(),
            name.to_string(),
        );
        let mut notices = Vec::new();
        let pass_env = LayeredSettings::global().map_or_else(Vec::new, |settings| {
            let file = ProviderInstances::file_path().and_then(|p| std::fs::read_to_string(p).ok());
            McpServer::pass_env(
                name,
                &settings.mcp_pass_keys(),
                &ProviderKeys::names(file.as_deref()),
                &|key| std::env::var_os(key),
                &mut notices,
            )
        });
        for notice in notices {
            tracing::warn!("{notice}");
        }
        let result = McpServer::start(workspace_root, config, pass_env).await;
        let mut errors = START_ERRORS.lock().unwrap_or_else(PoisonError::into_inner);
        match result {
            Ok(server) => {
                errors.remove(&key);
                Ok(Arc::new(server))
            }
            Err(reason) => {
                errors.insert(key, reason.clone());
                Err(reason)
            }
        }
    }

    fn start_error(workspace_root: &Path, thread_id: &str, name: &str) -> Option<String> {
        let key = (
            workspace_root.to_path_buf(),
            thread_id.to_string(),
            name.to_string(),
        );
        START_ERRORS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned()
    }

    /// One server's state. `started` is `None` while a run starts the thread's servers.
    fn state_of(
        name: &str,
        config: &McpServerConfig,
        started: Option<&BTreeMap<String, Arc<McpServer>>>,
        error: Option<String>,
    ) -> McpServerState {
        let state = match started.map(|s| s.get(name)) {
            None => McpState::Starting,
            Some(Some(server)) if server.is_alive() => McpState::Running {
                tools: server.tools.iter().map(|t| t.name.to_string()).collect(),
            },
            Some(Some(_)) => McpState::Failed {
                error: error.unwrap_or_else(|| "the server exited".to_string()),
            },
            Some(None) => error.map_or(McpState::Stopped, |error| McpState::Failed { error }),
        };
        McpServerState {
            name: name.to_string(),
            state,
            command: config.command.clone(),
            allowed: config.tools.clone(),
        }
    }

    /// The servers configured for `scope`, root first; deeper folders replace same names.
    pub fn collect(
        workspace_root: &Path,
        scope: &str,
    ) -> (BTreeMap<String, McpServerConfig>, Vec<String>) {
        let mut servers = BTreeMap::new();
        let mut warnings = Vec::new();
        if !RepoTrust::is_trusted(workspace_root) {
            warnings.push(format!(
                "MCP servers not started: {}",
                RepoTrust::refusal(workspace_root)
            ));
            return (servers, warnings);
        }
        if let Some(settings) = LayeredSettings::global() {
            for ignored in settings.mcp_pass_keys().ignored {
                warnings.push(format!(
                    "{MCP_PASS_KEYS} in {} ignored: {}",
                    ignored.origin.source, ignored.reason
                ));
            }
        }
        for folder in ScopeHelpers::folder_chain(scope) {
            match ScopeHelpers::read_connor_meta(workspace_root, &folder) {
                Ok(Some(meta)) => servers.extend(meta.mcp),
                Ok(None) => {}
                Err(err) => {
                    warnings.push(format!(
                        "MCP servers in `{folder}/{META_FILE}` ignored: {err}"
                    ));
                }
            }
        }
        (servers, warnings)
    }

    /// The servers configured for the thread and whether each runs in this process now.
    /// Also returns warnings for configs that cannot be read.
    pub fn status(input: McpStart<'_>) -> (Vec<McpServerState>, Vec<String>) {
        let McpStart {
            workspace_root,
            thread_id,
            scope,
        } = input;
        let (configs, warnings) = Self::collect(workspace_root, scope);
        let entry = Self::thread_entry(workspace_root, thread_id, false);
        let none = BTreeMap::new();
        let guard = entry.as_ref().map(|e| e.try_lock());
        let started = match &guard {
            None => Some(&none),
            Some(Ok(servers)) => Some(&**servers),
            Some(Err(_)) => None,
        };
        let servers = configs
            .iter()
            .map(|(name, config)| {
                let error = Self::start_error(workspace_root, thread_id, name);
                Self::state_of(name, config, started, error)
            })
            .collect();
        (servers, warnings)
    }

    pub fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    /// `(server, tool)` for an exposed MCP tool name.
    pub fn resolve(&self, name: &str) -> Option<(&str, &str)> {
        self.targets
            .get(name)
            .map(|t| (t.server_name.as_str(), t.tool.as_str()))
    }

    /// `None` when `name` is not an MCP tool of this run. With [`Gate::Check`] every call
    /// asks the user first.
    pub async fn execute(&self, name: &str, input: &Value, gate: Gate) -> Option<ToolOutcome> {
        let target = self.targets.get(name)?;
        if gate == Gate::Check {
            return Some(ToolOutcome::NeedsApproval(Approval::Mcp {
                server: target.server_name.clone(),
                tool: target.tool.clone(),
                input: input.clone(),
            }));
        }
        Some(target.call(input).await)
    }

    /// The thread's cache entry; `None` when there is nothing started and nothing to start.
    fn thread_entry(workspace_root: &Path, thread_id: &str, create: bool) -> Option<ThreadServers> {
        let key = (workspace_root.to_path_buf(), thread_id.to_string());
        let mut all = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
        if create {
            let entry = all.entry(key).or_insert_with(|| ThreadEntry {
                servers: ThreadServers::default(),
                last_used: Instant::now(),
            });
            entry.last_used = Instant::now();
            return Some(entry.servers.clone());
        }
        all.get(&key).map(|entry| entry.servers.clone())
    }

    async fn stop_unused(
        started: &mut BTreeMap<String, Arc<McpServer>>,
        configs: &BTreeMap<String, McpServerConfig>,
    ) {
        let unused: Vec<String> = started
            .keys()
            .filter(|name| !configs.contains_key(*name))
            .cloned()
            .collect();
        for name in unused {
            if let Some(server) = started.remove(&name) {
                server.stop().await;
            }
        }
    }

    /// Tool specs and targets for the started servers.
    fn expose(started: &BTreeMap<String, Arc<McpServer>>, notices: &mut Vec<String>) -> Self {
        let mut out = Self::default();
        for (server_name, server) in started {
            for tool in &server.tools {
                let name = format!(
                    "{MCP_PREFIX}{}__{}",
                    Self::clean(server_name),
                    Self::clean(&tool.name)
                );
                if name.len() > MAX_TOOL_NAME || out.targets.contains_key(&name) {
                    notices.push(format!(
                        "MCP tool `{}` of server `{server_name}` skipped: the name `{name}` is too long or not unique",
                        tool.name
                    ));
                    continue;
                }
                let description = tool.description.as_deref().map_or_else(
                    || format!("Tool `{}` of MCP server `{server_name}`.", tool.name),
                    str::to_string,
                );
                out.specs.push(ToolSpec {
                    name: name.clone(),
                    description,
                    input_schema: Value::Object((*tool.input_schema).clone()),
                });
                out.targets.insert(
                    name,
                    McpTarget {
                        server_name: server_name.clone(),
                        tool: tool.name.to_string(),
                        server: Arc::clone(server),
                    },
                );
            }
        }
        out
    }

    /// Tool names allow only `[A-Za-z0-9_-]`.
    fn clean(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// The text the model sees: text parts joined; other parts are noted, not sent.
    fn render(result: CallToolResult) -> ToolOutcome {
        let parts: Vec<String> = result
            .content
            .iter()
            .map(|part| match part {
                ContentBlock::Text(t) => t.text.clone(),
                ContentBlock::Image(_) => "[image omitted]".to_string(),
                ContentBlock::Audio(_) => "[audio omitted]".to_string(),
                ContentBlock::Resource(r) => match &r.resource {
                    ResourceContents::TextResourceContents { text, .. } => text.clone(),
                    ResourceContents::BlobResourceContents { uri, .. } => {
                        format!("[binary resource {uri} omitted]")
                    }
                    _ => "[resource omitted]".to_string(),
                },
                ContentBlock::ResourceLink(link) => format!("[resource link: {}]", link.uri),
                _ => "[unsupported content omitted]".to_string(),
            })
            .collect();
        let text = match (&result.structured_content, parts.is_empty()) {
            (Some(structured), true) => structured.to_string(),
            _ => parts.join("\n"),
        };
        ToolOutcome::Done {
            content: ToolHelpers::cap(text),
            is_error: result.is_error == Some(true),
        }
    }
}

impl McpTarget {
    async fn call(&self, input: &Value) -> ToolOutcome {
        let error = |content: String| ToolOutcome::Done {
            content,
            is_error: true,
        };
        let arguments = match input {
            Value::Object(map) => map.clone(),
            Value::Null => serde_json::Map::new(),
            _ => return error("MCP tool arguments must be a JSON object".to_string()),
        };
        let params = CallToolRequestParams::new(self.tool.clone()).with_arguments(arguments);
        let timeout = self
            .server
            .config
            .call_timeout_secs
            .map_or(CALL_TIMEOUT, Duration::from_secs);
        match tokio::time::timeout(timeout, self.server.client.call_tool(params)).await {
            Err(_) => error(format!(
                "MCP server `{}` did not answer within {}s",
                self.server_name,
                timeout.as_secs()
            )),
            Ok(Err(err)) => error(format!("MCP server `{}`: {err}", self.server_name)),
            Ok(Ok(result)) => McpTools::render(result),
        }
    }
}

impl McpServer {
    /// The provider keys user-level `mcp.passKeys` gives server `name` (#609): only names
    /// in `known` (the provider key names), with their value from `var`. Unknown names
    /// get a notice.
    pub(crate) fn pass_env(
        name: &str,
        pass: &McpPassKeys,
        known: &[String],
        var: &dyn Fn(&str) -> Option<std::ffi::OsString>,
        notices: &mut Vec<String>,
    ) -> Vec<(String, std::ffi::OsString)> {
        let Some((names, _)) = pass.servers.get(name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for key in names {
            if !known.contains(key) {
                notices.push(format!(
                    "{MCP_PASS_KEYS}.{name}: `{key}` is not a provider key name; not passed"
                ));
                continue;
            }
            if let Some(value) = var(key) {
                out.push((key.clone(), value));
            }
        }
        out
    }

    /// Spawns the server, runs the MCP handshake, and lists its tools, within the start
    /// timeout. The error includes the end of the server's stderr.
    async fn start(
        workspace_root: &Path,
        config: &McpServerConfig,
        pass_env: Vec<(String, std::ffi::OsString)>,
    ) -> Result<Self, String> {
        let Some((program, args)) = config.command.split_first() else {
            return Err("`command` is empty".to_string());
        };
        let mut command = tokio::process::Command::new(program);
        crate::scope::ChildEnv::scrub(command.as_std_mut());
        for (name, value) in pass_env {
            command.env(name, value);
        }
        command
            .args(args)
            .envs(&config.env)
            .current_dir(workspace_root);
        #[cfg(unix)]
        command.process_group(0);
        let (transport, stderr) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("cannot run `{program}`: {err}"))?;
        let group = crate::scope::GroupKiller::track(transport.id(), workspace_root);
        let stderr = tokio::spawn(Self::stderr_tail(stderr));
        let timeout = config
            .start_timeout_secs
            .map_or(START_TIMEOUT, Duration::from_secs);
        let started = tokio::time::timeout(timeout, async {
            let client = ().serve(transport).await.map_err(|err| err.to_string())?;
            let tools = client
                .list_all_tools()
                .await
                .map_err(|err| format!("cannot list tools: {err}"))?;
            Ok::<_, String>((client, tools))
        })
        .await
        .unwrap_or_else(|_| Err(format!("no answer within {}s", timeout.as_secs())));
        let (client, tools) = match started {
            Ok(started) => started,
            Err(reason) => {
                // The child is gone or being killed; its stderr ends soon.
                let tail = tokio::time::timeout(Duration::from_secs(1), stderr)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let tail = tail.trim();
                return Err(if tail.is_empty() {
                    reason
                } else {
                    format!("{reason}\n{tail}")
                });
            }
        };
        let tools = match &config.tools {
            Some(allowed) => tools
                .into_iter()
                .filter(|t| allowed.iter().any(|a| *a == t.name))
                .collect(),
            None => tools,
        };
        Ok(Self {
            _group: group,
            config: config.clone(),
            client,
            tools,
        })
    }

    fn is_alive(&self) -> bool {
        !self.client.is_closed() && !self.client.peer().is_transport_closed()
    }

    /// Closes the connection and waits briefly; dropping the client kills the child.
    async fn stop(self: Arc<Self>) {
        if let Ok(mut server) = Arc::try_unwrap(self) {
            let _ = server.client.close_with_timeout(STOP_TIMEOUT).await;
        }
    }

    /// Reads stderr to the end (so the child never blocks on it) and keeps the last bytes.
    async fn stderr_tail(stderr: Option<tokio::process::ChildStderr>) -> String {
        let Some(mut stderr) = stderr else {
            return String::new();
        };
        let mut kept = Vec::new();
        let mut buf = [0_u8; 4096];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
            kept.extend_from_slice(&buf[..n]);
            if kept.len() > 2 * STDERR_TAIL {
                kept.drain(..kept.len() - STDERR_TAIL);
            }
        }
        let start = kept.len().saturating_sub(STDERR_TAIL);
        String::from_utf8_lossy(&kept[start..]).to_string()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    #[test]
    fn user_pass_keys_reach_only_their_server_and_only_known_names() {
        use crate::config::{SettingOrigin, SettingsLayer};
        let origin = SettingOrigin {
            layer: SettingsLayer::User,
            source: "user".to_string(),
        };
        let mut pass = McpPassKeys::default();
        let names = vec!["OPENAI_API_KEY".to_string(), "HOME_SECRET".to_string()];
        pass.servers.insert("docs".to_string(), (names, origin));
        let known = vec![
            "OPENAI_API_KEY".to_string(),
            "ANTHROPIC_API_KEY".to_string(),
        ];
        let var = |k: &str| Some(std::ffi::OsString::from(format!("v-{k}")));
        let mut notices = Vec::new();
        let docs = McpServer::pass_env("docs", &pass, &known, &var, &mut notices);
        assert_eq!(
            docs,
            [("OPENAI_API_KEY".to_string(), "v-OPENAI_API_KEY".into())]
        );
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("HOME_SECRET"));
        let other = McpServer::pass_env("other", &pass, &known, &var, &mut notices);
        assert!(other.is_empty());
    }

    #[test]
    fn repo_pass_keys_are_not_a_server() {
        let repo = fresh_dir("mcp-pass-keys");
        std::fs::write(
            repo.join(META_FILE),
            r#"{ "mcp": { "passKeys": { "x": ["OPENAI_API_KEY"] }, "s": { "command": ["true"] } } }"#,
        )
        .unwrap();
        let meta = ScopeHelpers::read_connor_meta(&repo, ".").unwrap().unwrap();
        assert_eq!(meta.mcp.keys().collect::<Vec<_>>(), ["s"]);
    }

    use super::*;

    #[test]
    fn config_merges_root_to_scope_and_deeper_folders_win() {
        let dir = crate::scope::TestRepo::new("mcp-test");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(
            dir.join(META_FILE),
            json!({ "title": "R", "oneLiner": "r", "mcp": {
                "docs": { "command": ["docs-server"] },
                "db": { "command": ["db-server", "--ro"], "tools": ["query"] } } })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("a").join(META_FILE),
            json!({ "title": "A", "oneLiner": "a", "mcp": {
                "db": { "command": ["db-server", "--rw"], "env": { "DB": "a" } } } })
            .to_string(),
        )
        .unwrap();
        let (servers, warnings) = McpTools::collect(&dir, "a/b");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(servers.keys().collect::<Vec<_>>(), ["db", "docs"]);
        let db = &servers["db"];
        assert_eq!(db.command, ["db-server", "--rw"]);
        assert_eq!(db.env.get("DB").map(String::as_str), Some("a"));
        assert_eq!(db.tools, None, "the deeper entry replaces the whole server");
        let (root_only, _) = McpTools::collect(&dir, ".");
        assert_eq!(root_only["db"].command, ["db-server", "--ro"]);
    }

    /// A minimal stdio MCP server (one JSON-RPC message per line) with tools `echo` and
    /// `other`.
    const FAKE_MCP: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      ver=$(printf '%s\n' "$line" | sed -n 's/.*"protocolVersion":"\([^"]*\)".*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"%s","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"}}}\n' "$id" "$ver" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo","inputSchema":{"type":"object"}},{"name":"other","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"no such method"}}\n' "$id" ;;
  esac
done
"#;

    /// `FAKE_MCP` that writes its process id to the returned file first.
    pub(crate) fn pid_server(dir: &Path) -> PathBuf {
        let pid = dir.join("pid");
        std::fs::write(
            dir.join("fake-mcp.sh"),
            format!("echo $$ > '{}'\n{FAKE_MCP}", pid.display()),
        )
        .unwrap();
        std::fs::write(
            dir.join(META_FILE),
            json!({ "mcp": { "fake": {
                "command": ["sh", dir.join("fake-mcp.sh").display().to_string()] } } })
            .to_string(),
        )
        .unwrap();
        pid
    }

    fn fresh_dir(name: &str) -> crate::scope::TestRepo {
        crate::scope::TestRepo::new(&format!("mcp-{name}"))
    }

    pub(crate) fn alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    /// The server's process id, once it runs.
    pub(crate) async fn wait_for_pid(file: &Path) -> String {
        for _ in 0..200 {
            if let Ok(pid) = std::fs::read_to_string(file)
                && !pid.trim().is_empty()
            {
                return pid.trim().to_string();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        String::new()
    }

    pub(crate) async fn gone(pid: &str) -> bool {
        for _ in 0..500 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        false
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_thread_ends_the_process_from_a_plain_thread() {
        let dir = fresh_dir("stop");
        let id = "t-stop";
        let pid_file = pid_server(&dir);
        let start = || McpStart {
            workspace_root: &dir,
            thread_id: id,
            scope: ".",
        };
        let (tools, notices) = McpTools::start(start()).await;
        assert_eq!(tools.specs().len(), 2, "{notices:?}");
        let pid = wait_for_pid(&pid_file).await;
        assert!(alive(&pid), "the server runs");
        drop(tools);

        // The TUI deletes from its own thread, outside the runtime.
        std::thread::spawn(move || McpTools::stop_thread(id))
            .join()
            .unwrap();
        assert!(gone(&pid).await, "the server process is gone");
        let (servers, _) = McpTools::status(start());
        assert_eq!(servers[0].state, McpState::Stopped);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_all_ends_the_servers_before_it_returns() {
        let dir = fresh_dir("stop-all");
        let id = "t-stop-all";
        let pid_file = pid_server(&dir);
        let start = || McpStart {
            workspace_root: &dir,
            thread_id: id,
            scope: ".",
        };
        drop(McpTools::start(start()).await);
        let pid = wait_for_pid(&pid_file).await;
        assert!(alive(&pid), "the server runs");
        McpTools::stop_all_where(|thread| thread == id).await;
        assert!(gone(&pid).await, "the server process is gone");
        let (servers, _) = McpTools::status(start());
        assert_eq!(servers[0].state, McpState::Stopped);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn idle_threads_lose_their_servers_unless_a_run_holds_them() {
        let dir = fresh_dir("idle");
        let id = "t-idle";
        let pid_file = pid_server(&dir);
        let start = || McpStart {
            workspace_root: &dir,
            thread_id: id,
            scope: ".",
        };
        let (tools, _) = McpTools::start(start()).await;
        let pid = wait_for_pid(&pid_file).await;

        McpTools::reap_idle_where(Duration::ZERO, |t| t == id);
        assert!(alive(&pid), "a run still holds the server");
        let (servers, _) = McpTools::status(start());
        assert!(matches!(servers[0].state, McpState::Running { .. }));

        drop(tools);
        McpTools::reap_idle_where(IDLE_AFTER, |t| t == id);
        let (servers, _) = McpTools::status(start());
        assert!(
            matches!(servers[0].state, McpState::Running { .. }),
            "recently used"
        );
        McpTools::reap_idle_where(Duration::ZERO, |t| t == id);
        assert!(gone(&pid).await, "the idle server is stopped");
    }

    #[test]
    fn the_state_is_a_flat_tag_beside_its_data() {
        let server = |state| McpServerState {
            name: "docs".to_string(),
            state,
            command: vec!["docs-mcp".to_string()],
            allowed: None,
        };
        let running = server(McpState::Running {
            tools: vec!["search".to_string()],
        });
        assert_eq!(
            serde_json::to_value(running).unwrap(),
            json!({ "name": "docs", "state": "running", "tools": ["search"], "command": ["docs-mcp"] })
        );
        let failed = server(McpState::Failed {
            error: "bad token".to_string(),
        });
        assert_eq!(
            serde_json::to_value(failed).unwrap(),
            json!({ "name": "docs", "state": "failed", "error": "bad token", "command": ["docs-mcp"] })
        );
        assert_eq!(McpState::Stopped.as_str(), "stopped");
    }

    #[tokio::test]
    async fn status_shows_failures_and_restart_starts_the_server_again() {
        let dir = crate::scope::TestRepo::new("mcp-status");
        std::fs::write(dir.join("fake-mcp.sh"), FAKE_MCP).unwrap();
        let write_meta = |good: bool| {
            let fake = vec![
                "sh".to_string(),
                dir.join("fake-mcp.sh").display().to_string(),
            ];
            let bad = vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo 'bad token' >&2; exit 3".to_string(),
            ];
            std::fs::write(
                dir.join(META_FILE),
                json!({ "mcp": {
                    "fake": { "command": if good { fake } else { bad }, "tools": ["echo"] },
                    "idle": { "command": ["idle-server"] } } })
                .to_string(),
            )
            .unwrap();
        };
        let start = || McpStart {
            workspace_root: &dir,
            thread_id: "t-status",
            scope: ".",
        };
        write_meta(false);
        let (servers, _) = McpTools::status(start());
        assert_eq!(servers[0].name, "fake");
        assert_eq!(servers[0].state, McpState::Stopped, "not started yet");
        assert_eq!(servers[0].allowed, Some(vec!["echo".to_string()]));

        let (tools, notices) = McpTools::start(start()).await;
        assert!(tools.specs().is_empty());
        assert_eq!(notices.len(), 2, "{notices:?}");
        let (servers, _) = McpTools::status(start());
        let fake = &servers[0];
        assert!(
            matches!(&fake.state, McpState::Failed { error } if error.contains("bad token")),
            "{fake:?}"
        );
        assert_eq!(servers[1].name, "idle");
        assert!(matches!(servers[1].state, McpState::Failed { .. }));

        write_meta(true);
        let restarted = McpTools::restart(start(), "fake").await.unwrap();
        let running = McpState::Running {
            tools: vec!["echo".to_string()],
        };
        assert_eq!(restarted.state, running, "{restarted:?}");
        let (servers, _) = McpTools::status(start());
        assert_eq!(servers[0].state, running);

        let err = McpTools::restart(start(), "nope").await.unwrap_err();
        assert!(err.contains("configured: fake, idle"), "{err}");
    }

    #[test]
    fn names_are_cleaned_and_results_rendered() {
        assert_eq!(McpTools::clean("git.hub/v2"), "git_hub_v2");
        let result: CallToolResult = serde_json::from_value(json!({ "content": [
            { "type": "text", "text": "one" },
            { "type": "image", "data": "AA==", "mimeType": "image/png" },
            { "type": "resource", "resource": { "uri": "file:///x", "text": "two" } } ],
            "isError": true }))
        .unwrap();
        assert_eq!(
            McpTools::render(result),
            ToolOutcome::Done {
                content: "one\n[image omitted]\ntwo".to_string(),
                is_error: true
            }
        );
    }
}
