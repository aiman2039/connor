//! Pinned upstream spec refs. `spec-fingerprint.txt` next to this crate
//! records the `openapi.yaml` blob this code was verified against;
//! `scripts/check_spec_refs.sh` fails CI when the upstream ref drifts.

/// Upstream OpenAPI repository the Chat Completions, Completions, and
/// Responses shapes follow.
pub const OPENAI_SPEC_REPO: &str = "https://github.com/openai/openai-openapi";

/// Pinned ref of [`OPENAI_SPEC_REPO`] the fingerprint was taken at.
pub const OPENAI_SPEC_REF: &str = "main";

/// Spec file the surface shapes follow.
pub const OPENAI_SPEC_FILE: &str = "openapi.yaml";
