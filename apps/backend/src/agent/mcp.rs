//! MCP servers as tool sources.
//!
//! Each server in `.connor.jsonc` `mcp` (root → thread scope; a deeper folder replaces a
//! server of the same name) runs as a stdio child process (argv, no shell) from the
//! thread's root. Its tools go to the model as `mcp__<server>__<tool>`. Every call needs
//! the user's approval. Started servers stay up per thread for the life of the process;
//! a changed config restarts the server, a removed one stops it. A server that does not
//! start becomes a notice; the run continues without it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock, ResourceContents, Tool};
use rmcp::service::RunningService;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt};
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncReadExt;

use super::tools::{Approval, Gate, ToolHelpers, ToolOutcome};
use crate::llm::ToolSpec;
use crate::scope::{META_FILE, McpServerConfig, ScopeHelpers};

/// Prefix of every MCP tool name the model sees.
const MCP_PREFIX: &str = "mcp__";
const START_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_mins(1);
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// The strictest tool-name limit of the model APIs.
const MAX_TOOL_NAME: usize = 64;
/// Bytes of server stderr kept for a start failure message.
const STDERR_TAIL: usize = 2_000;

type Client = RunningService<RoleClient, ()>;

/// Started servers of one thread, by server name.
type ThreadServers = Arc<tokio::sync::Mutex<BTreeMap<String, Arc<McpServer>>>>;

/// Started servers per (thread root, thread id), for the life of the process.
static STARTED: LazyLock<Mutex<HashMap<(PathBuf, String), ThreadServers>>> =
    LazyLock::new(Default::default);

/// One running MCP server and the tools it gives to the model.
struct McpServer {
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpState {
    Running,
    /// A run is starting the thread's servers now.
    Starting,
    /// Not started yet (servers start with the thread's first run in this process), or
    /// it failed to start or exited. A start failure is a notice of that run.
    Stopped,
}

/// One configured MCP server of a thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct McpServerState {
    pub name: String,
    pub state: McpState,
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
            match McpServer::start(workspace_root, &config).await {
                Ok(server) => {
                    started.insert(name, Arc::new(server));
                }
                Err(reason) => {
                    notices.push(format!("MCP server `{name}` is not available: {reason}"));
                }
            }
        }
        let tools = Self::expose(&started, &mut notices);
        (tools, notices)
    }

    /// The servers configured for `scope`, root first; deeper folders replace same names.
    pub fn collect(
        workspace_root: &Path,
        scope: &str,
    ) -> (BTreeMap<String, McpServerConfig>, Vec<String>) {
        let mut servers = BTreeMap::new();
        let mut warnings = Vec::new();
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
        let started = entry.as_ref().map(|e| e.try_lock());
        let servers = configs
            .keys()
            .map(|name| {
                let state = match &started {
                    None => McpState::Stopped,
                    Some(Err(_)) => McpState::Starting,
                    Some(Ok(servers)) => match servers.get(name) {
                        Some(server) if server.is_alive() => McpState::Running,
                        _ => McpState::Stopped,
                    },
                };
                McpServerState {
                    name: name.clone(),
                    state,
                }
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
            return Some(all.entry(key).or_default().clone());
        }
        all.get(&key).cloned()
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
    /// Spawns the server, runs the MCP handshake, and lists its tools, within the start
    /// timeout. The error includes the end of the server's stderr.
    async fn start(workspace_root: &Path, config: &McpServerConfig) -> Result<Self, String> {
        let Some((program, args)) = config.command.split_first() else {
            return Err("`command` is empty".to_string());
        };
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .envs(&config.env)
            .current_dir(workspace_root);
        let (transport, stderr) = TokioChildProcess::builder(command)
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("cannot run `{program}`: {err}"))?;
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
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn config_merges_root_to_scope_and_deeper_folders_win() {
        let dir = std::env::temp_dir().join(format!("connor-mcp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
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
