#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::print_stdout,
        clippy::print_stderr,
        reason = "test fixtures, assertions, and debug output may panic/print"
    )
)]
//! Anthropic Messages surface: request/response shapes translated to and
//! from the Codex Responses API, plus the official error body.
//!
//! Pure types, validation, and streaming events only. No database,
//! admission, credentials, relay, or HTTP server. Shared Responses
//! machinery (accumulator, limits, [`openai_compat::CompatError`]) is
//! reused from [`openai_compat`] instead of duplicated.

mod envelope;
mod mapping;
mod spec;
mod usage;

pub use envelope::{error_body, error_kind};
pub use mapping::{
    MessageRender, anthropic_message, anthropic_start_event, anthropic_stop_events,
    content_block_stop, input_json_delta_event, message_id, messages_to_responses, stop_reason,
    text_block_start, text_delta_event, tool_block_start,
};
pub use spec::{ANTHROPIC_API_VERSION, ANTHROPIC_SPEC_URL};
pub use usage::{AnthropicStreamUsage, AnthropicUsage, message_usage};

#[cfg(test)]
#[path = "tests/mapping_test.rs"]
mod mapping_test;

#[cfg(test)]
#[path = "tests/usage_test.rs"]
mod usage_test;

#[cfg(test)]
#[path = "tests/envelope_test.rs"]
mod envelope_test;
