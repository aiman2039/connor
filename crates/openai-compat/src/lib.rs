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
//! OpenAI-compatible surface: Chat Completions, legacy Completions, and
//! Responses request/response shapes translated to and from the Codex
//! Responses API, plus the official error body.
//!
//! Pure types, validation, and streaming events only. No database,
//! admission, credentials, relay, or HTTP server.
//!
//! Anything with model-visible semantics and no Responses equivalent is
//! rejected ([`CompatError::InvalidRequest`]) instead of silently dropped,
//! so requests fail loudly instead of degrading silently.

mod accumulator;
mod cache_options;
mod envelope;
mod error;
mod limits;
mod mapping_chat;
mod mapping_completions;
mod reported_usage;
mod spec;
mod sse;

pub use accumulator::{
    ChatChunkInput, ContentSegment, ResponsesAccumulator, ToolCall, ToolCallChunkInput,
};
pub use cache_options::validate_cache_options;
pub use envelope::{error_body, error_class};
pub use error::CompatError;
pub use limits::{
    OutputLimit, anthropic_output_limit, chat_output_limit, completions_output_limit,
    responses_output_limit,
};
pub use mapping_chat::{CompatKind, chat_to_responses, normalize_responses_request};
pub use mapping_completions::completions_to_responses;
pub use reported_usage::ReportedUsage;
pub use spec::{OPENAI_SPEC_FILE, OPENAI_SPEC_REF, OPENAI_SPEC_REPO};
pub use sse::SseDecoder;

#[cfg(test)]
#[path = "tests/limits_test.rs"]
mod limits_test;

#[cfg(test)]
#[path = "tests/mapping_chat_test.rs"]
mod mapping_chat_test;

#[cfg(test)]
#[path = "tests/pi_messaging_test.rs"]
mod pi_messaging_test;

#[cfg(test)]
#[path = "tests/translate_test.rs"]
mod translate_test;

#[cfg(test)]
#[path = "tests/envelope_test.rs"]
mod envelope_test;
