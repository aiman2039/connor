//! The limits of an agent run, shared by every frontend.

use super::permissions::PermissionMode;

/// How long a run may go on and how much it may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunLimits {
    /// Output tokens of one model call. `0` = no limit but the model's own.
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
    pub const DEFAULT_MAX_TOKENS: u32 = 0;
    /// No limit on model calls per message.
    pub const DEFAULT_MAX_STEPS: usize = 0;
    pub const DEFAULT_COMPACT_AT_TOKENS: u64 = 150_000;

    /// Parses a context window size: `120000`, `120k`, `1m` or `off` (0 = no compaction).
    ///
    /// ```
    /// use connor_backend::agent::RunLimits;
    /// assert_eq!(RunLimits::parse_context_window("128k"), Ok(128_000));
    /// assert_eq!(RunLimits::parse_context_window("1m"), Ok(1_000_000));
    /// assert_eq!(RunLimits::parse_context_window("off"), Ok(0));
    /// ```
    pub fn parse_context_window(raw: &str) -> Result<u64, String> {
        let text = raw.trim().to_ascii_lowercase();
        if matches!(text.as_str(), "off" | "never") {
            return Ok(0);
        }
        let cleaned: String = text.chars().filter(|c| *c != ',' && *c != '_').collect();
        let (digits, scale) = if let Some(rest) = cleaned.strip_suffix('k') {
            (rest, 1_000)
        } else if let Some(rest) = cleaned.strip_suffix('m') {
            (rest, 1_000_000)
        } else {
            (cleaned.as_str(), 1)
        };
        let n = digits
            .parse::<u64>()
            .map_err(|_| format!("`{raw}` is not a context window size (use 128000 or 128k)"))?;
        n.checked_mul(scale)
            .ok_or_else(|| format!("`{raw}` is not a context window size"))
    }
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
