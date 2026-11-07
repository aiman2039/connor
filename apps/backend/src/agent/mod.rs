//! Connor's native agent loop and its scoped tools.

mod hooks;
mod runner;
mod sandbox;
mod store;
mod thread;
mod tools;

pub use hooks::HookHelpers;
pub use runner::{AgentError, AgentRunner};
pub use sandbox::Sandbox;
pub use store::{StoreError, ThreadHeader, ThreadStore};
pub use thread::{AgentEvent, AgentThread, ContextItem, Decision, PendingTools, RunEnd, ToolCall};
pub use tools::{Approval, Gate, ToolContext, ToolHelpers, ToolOutcome};
