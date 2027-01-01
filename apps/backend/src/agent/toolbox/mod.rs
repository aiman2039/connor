//! What the model can call: the built-in tools, their sandbox, the todo list, the plan proposal, `ask_user`, `connor_check`,
//! `scip_query`, `glob`, `grep`, `web_fetch`, the TypeScript verify allowlist and MCP servers.

pub(in crate::agent) mod ask;
pub(in crate::agent) mod check_tool;
pub(in crate::agent) mod evidence;
pub(in crate::agent) mod jobs;
pub(in crate::agent) mod mcp;
pub(in crate::agent) mod permissions;
mod plan_text;
pub(in crate::agent) mod proposal;
pub(in crate::agent) mod rules;
pub(in crate::agent) mod sandbox;
pub(in crate::agent) mod scip_tool;
pub(in crate::agent) mod search;
pub(in crate::agent) mod todo;
pub(in crate::agent) mod tools;
pub(in crate::agent) mod ts_verify;
pub(in crate::agent) mod web_tool;
