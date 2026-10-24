use serde_json::Value;

/// Usage parsed from Anthropic Messages events. Plain input tokens exclude
/// served cache: a cached request reports most of its input as cache reads
/// (and cache creation on a write), so the total input below is the only
/// billable figure. Reasoning breakdowns have no Messages equivalent: they
/// stay unknown, never zero.
///
/// A partial or corrupt input reading must never become a known total:
/// `input_malformed` marks a present-but-unusable input-side counter
/// (negative, non-integer, or explicit null), and the totals below stay
/// unknown while it is set. Absent cache parts simply mean no cache was
/// used.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AnthropicUsage {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_creation_input_tokens: Option<i64>,
    pub cache_read_input_tokens: Option<i64>,
    pub input_malformed: bool,
}

impl AnthropicUsage {
    /// Total billable input: plain input plus cache reads and writes.
    /// Known only when plain input is known and no input-side counter
    /// arrived malformed; a missing or corrupt reading stays unknown
    /// instead of entering budget calculations as a smaller figure.
    #[must_use]
    pub fn total_input_tokens(&self) -> Option<i64> {
        if self.input_malformed {
            return None;
        }
        let total = self
            .input_tokens?
            .saturating_add(self.cache_creation_input_tokens.unwrap_or(0))
            .saturating_add(self.cache_read_input_tokens.unwrap_or(0));
        Some(total)
    }

    /// Cache tokens held separately from plain input (reads plus writes),
    /// for diagnostics: a known subtotal with possibly incomplete total
    /// coverage. Unknown when malformed or when neither part is known,
    /// never zero.
    #[must_use]
    pub fn cached_tokens(&self) -> Option<i64> {
        if self.input_malformed {
            return None;
        }
        sum_known([
            self.cache_creation_input_tokens,
            self.cache_read_input_tokens,
        ])
    }
}

fn sum_known(parts: impl IntoIterator<Item = Option<i64>>) -> Option<i64> {
    let mut total = 0_i64;
    let mut known = false;
    for part in parts.into_iter().flatten() {
        total = total.saturating_add(part);
        known = true;
    }
    known.then_some(total)
}

/// Reports one counter into its slot. Last reported wins: an absent
/// counter leaves the slot untouched, while a present one replaces it —
/// valid or not. Returns true when the counter is present but unusable
/// (anything but a non-negative integer, explicit null included): callers
/// poison their totals with it, so a corrupt reading stays unknown
/// instead of silently contributing zero.
fn report(slot: &mut Option<i64>, usage: Option<&Value>, name: &str) -> bool {
    let Some(value) = usage.and_then(|usage| usage.get(name)) else {
        return false;
    };
    if let Some(tokens) = value.as_i64().filter(|tokens| *tokens >= 0) {
        *slot = Some(tokens);
        false
    } else {
        *slot = None;
        true
    }
}

impl AnthropicUsage {
    /// Folds one usage object into the running totals. Used once for a
    /// buffered message and once per stream event: the final measurement
    /// is authoritative, so a later reading replaces the earlier one
    /// instead of the first reading sticking. Output counts only from the
    /// final side (stream deltas, or the single buffered object): an
    /// opening reading never establishes output, so an omitted final
    /// counter leaves output unknown instead of keeping a stale count.
    fn apply(&mut self, usage: Option<&Value>, final_side: bool) {
        let mut malformed = false;
        malformed |= report(&mut self.input_tokens, usage, "input_tokens");
        malformed |= report(
            &mut self.cache_creation_input_tokens,
            usage,
            "cache_creation_input_tokens",
        );
        malformed |= report(
            &mut self.cache_read_input_tokens,
            usage,
            "cache_read_input_tokens",
        );
        self.input_malformed |= malformed;
        if final_side {
            report(&mut self.output_tokens, usage, "output_tokens");
        }
    }
}

fn tokens(usage: Option<&Value>) -> AnthropicUsage {
    let mut parsed = AnthropicUsage::default();
    parsed.apply(usage, true);
    parsed
}

/// Parses one non-streaming `message` object into its id and usage.
/// Unknown shapes yield no id and unknown usage instead of failing: the
/// relay archives the raw body regardless.
pub fn message_usage(body: &Value) -> (Option<String>, AnthropicUsage) {
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    (id, tokens(body.get("usage")))
}

/// Incremental usage tracker for one Anthropic SSE stream. Feed each
/// `message_start` / `message_delta` / `message_stop` data payload;
/// anything else is ignored, so a new event type can never corrupt
/// accounting.
#[derive(Debug, Default)]
pub struct AnthropicStreamUsage {
    id: Option<String>,
    usage: AnthropicUsage,
    stopped: bool,
    first_output_at: Option<time::OffsetDateTime>,
    terminal_at: Option<time::OffsetDateTime>,
}

impl AnthropicStreamUsage {
    /// Folds one SSE data payload into the running totals. The final
    /// measurement is authoritative: usage objects report cumulative
    /// counters, so a later reading replaces the earlier one. A
    /// present-but-unusable counter clears its slot and poisons the input
    /// totals instead of keeping a stale earlier value.
    pub fn feed(&mut self, event: &str, data: &Value) {
        match event {
            "message_start" => {
                let message = data.get("message").unwrap_or(data);
                if let Some(id) = message
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                {
                    self.id = Some(id.to_string());
                }
                self.usage.apply(message.get("usage"), false);
            }
            "message_delta" => {
                self.usage.apply(data.get("usage"), true);
            }
            // First content arrival, not first network bytes: pings and
            // `message_start` carry no output, so they must not start the
            // clock. Buffered (non-streamed) replies never feed events,
            // which keeps first-output unknown for them.
            "content_block_delta" => {
                if self.first_output_at.is_none() {
                    self.first_output_at = Some(time::OffsetDateTime::now_utc());
                }
            }
            "message_stop" => {
                self.stopped = true;
                if self.terminal_at.is_none() {
                    self.terminal_at = Some(time::OffsetDateTime::now_utc());
                }
            }
            _ => {}
        }
    }

    /// The upstream message id, once `message_start` arrived.
    #[must_use]
    pub fn response_id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// Usage parsed so far. Missing counters stay unknown, never zero.
    #[must_use]
    pub fn usage(&self) -> AnthropicUsage {
        self.usage
    }

    /// Whether `message_stop` arrived: only then is the stream complete.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.stopped
    }

    /// When the first output event arrived, if any.
    #[must_use]
    pub fn first_output_at(&self) -> Option<time::OffsetDateTime> {
        self.first_output_at
    }

    /// When `message_stop` arrived, if it did.
    #[must_use]
    pub fn terminal_at(&self) -> Option<time::OffsetDateTime> {
        self.terminal_at
    }
}
