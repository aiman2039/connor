//! Pinned upstream spec refs. The Messages API is versioned by the
//! `anthropic-version` request header; [`ANTHROPIC_API_VERSION`] is the
//! version this surface implements and the user docs quote.
//! `scripts/check_spec_refs.sh` fails CI when the pins drift.

/// Documented Anthropic API version this surface implements.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";

/// Where the Messages API is documented upstream.
pub const ANTHROPIC_SPEC_URL: &str = "https://docs.anthropic.com/en/api/messages";
