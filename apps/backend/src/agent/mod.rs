//! Connor's native agent loop and its scoped tools.

mod runner;
mod thread;
mod tools;

pub use runner::{AgentError, AgentRunner};
pub use thread::{AgentEvent, AgentThread, Decision, PendingTools, RunEnd, ToolCall};
pub use tools::{Approval, Gate, ToolContext, ToolHelpers, ToolOutcome};
