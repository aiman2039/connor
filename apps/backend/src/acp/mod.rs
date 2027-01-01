//! Connor as an [Agent Client Protocol](https://agentclientprotocol.com) agent (ACP v1,
//! JSON-RPC over stdio), so editors such as Zed, JetBrains IDEs and Neovim drive Connor's
//! agent loop. `connor acp` runs it.
//!
//! A thin adapter over [`crate::agent`]; the SDK (`agent-client-protocol`, pinned) is used
//! only in this module.
//!
//! | ACP | Connor |
//! | --- | --- |
//! | `initialize` | text prompts, embedded text resources and images (`promptCapabilities.image`); no audio; `loadSession` |
//! | `session/new {cwd}` | a new thread: root = git top-level of `cwd` (else `cwd`), scope = `cwd` relative to the root, empty goal, own git worktree by default |
//! | `session/load {sessionId}` | the saved thread; its transcript is replayed as updates |
//! | `session/set_config_option` `model` | what the thread runs on from now on: the API model, or a CLI instance (`cli:<id>`, `cli:<id>/<model>`); another provider gets the history handoff |
//! | `session/prompt` | [`AgentRunner::send`](crate::agent::AgentRunner::send) with the text blocks joined (resource links and embedded text resources as text with their URI); image blocks are attached as images (PNG, JPEG, GIF, WebP; ≤ 5 MB, ≤ 8 per prompt) |
//! | `session/update` | agent text → `agent_message_chunk`; tool call → `tool_call` (`pending`); tool result → `tool_call_update` (`completed`/`failed`, text, and a diff for `write_file`/`edit_file`); notices, hooks, checks and scope changes → `agent_thought_chunk` |
//! | `session/request_permission` | a paused write, command, unsandboxed command or MCP call; `allow_once` / `allow_always` / `reject_once` → `Decision::{AllowOnce, AllowAlways, Deny}`; a cancelled request denies |
//! | `session/cancel` | stops the model call or tool in progress and ends the run, and the prompts that wait for it; stop reason `cancelled` |
//! | stop reasons | end of turn → `end_turn`, output limit → `max_tokens`, step limit → `max_turn_requests`, provider refusal → `refusal` |
//!
//! A thread on a CLI instance (`cli:<id>`) runs the vendor's agent CLI through [`client`], with
//! the same updates and permission requests ("always" is not offered). Without an API key a
//! new session starts on the first CLI instance that is ready.
//!
//! Connor's own tools stay authoritative: the agent never calls the client's `fs/*` or
//! `terminal/*` methods, even when the client offers them, so the scope gate, the approval
//! rules and the OS sandbox apply to every read, write and command.
//!
//! MCP servers come from `.connor.jsonc` only. Servers the editor sends in `session/new`
//! or `session/load` are ignored (a log line on stderr says so).
//!
//! Stdout carries JSON-RPC only; logs go to stderr.
//!
//! [`client`] is the other direction: Connor as an ACP client that drives a user-installed
//! agent CLI for a provider instance.

pub mod client;
mod events;
mod models;
mod prompt;
mod server;
mod session;

pub use server::{AcpServer, AcpServerInput};
