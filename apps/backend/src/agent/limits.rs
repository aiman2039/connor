//! The limits of an agent run, shared by every frontend.

use super::permissions::PermissionMode;

/// How long a run may go on and how much it may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunLimits {
    /// Output tokens of one model call.
    pub max_tokens: u32,
    /// Model calls per `send`/`resume` before the run stops with [`super::RunEnd::StepLimit`].
    /// `0` = no limit.
    pub max_steps: usize,
    /// Compact the history before a model call once the previous call used more tokens
    /// than this. `0` = never compact automatically.
    pub compact_at_tokens: u64,
    /// Whether a call that needs approval asks the user (the `permissions` setting, #848).
    pub permissions: PermissionMode,
}

impl RunLimits {
    pub const DEFAULT_MAX_TOKENS: u32 = 16_000;
    /// No limit on model calls per message.
    pub const DEFAULT_MAX_STEPS: usize = 0;
    pub const DEFAULT_COMPACT_AT_TOKENS: u64 = 150_000;
}

impl Default for RunLimits {
    fn default() -> Self {
        Self {
            max_tokens: Self::DEFAULT_MAX_TOKENS,
            max_steps: Self::DEFAULT_MAX_STEPS,
            compact_at_tokens: Self::DEFAULT_COMPACT_AT_TOKENS,
            permissions: PermissionMode::current(),
        }
    }
}
