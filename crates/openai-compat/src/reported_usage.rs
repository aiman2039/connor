use serde_json::Value;

/// Provider-reported totals. Missing or invalid totals remain unknown.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReportedUsage {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cached_input_tokens: Option<i64>,
    pub reasoning_output_tokens: Option<i64>,
    pub first_output_at: Option<time::OffsetDateTime>,
    pub terminal_at: Option<time::OffsetDateTime>,
    pub terminal_kind: Option<&'static str>,
    pub incomplete_reason: Option<&'static str>,
}

impl ReportedUsage {
    pub fn from_value(usage: &Value) -> Self {
        Self {
            input_tokens: usage
                .get("input_tokens")
                .and_then(Value::as_i64)
                .filter(|value| *value >= 0),
            output_tokens: usage
                .get("output_tokens")
                .and_then(Value::as_i64)
                .filter(|value| *value >= 0),
            cached_input_tokens: usage
                .pointer("/input_tokens_details/cached_tokens")
                .and_then(Value::as_i64)
                .filter(|value| *value >= 0),
            reasoning_output_tokens: usage
                .pointer("/output_tokens_details/reasoning_tokens")
                .and_then(Value::as_i64)
                .filter(|value| *value >= 0),
            ..Self::default()
        }
    }

    pub fn observe_event(&mut self, event: &Value) {
        let kind = event.get("type").and_then(Value::as_str);
        if matches!(
            kind,
            Some("response.output_text.delta" | "response.function_call_arguments.delta")
        ) && event
            .get("delta")
            .and_then(Value::as_str)
            .is_some_and(|delta| !delta.is_empty())
            && self.first_output_at.is_none()
        {
            self.first_output_at = Some(time::OffsetDateTime::now_utc());
        }
        if !matches!(
            event.get("type").and_then(Value::as_str),
            Some("response.completed" | "response.incomplete" | "response.failed")
        ) {
            return;
        }
        self.terminal_at = Some(time::OffsetDateTime::now_utc());
        self.terminal_kind = match kind {
            Some("response.completed") => Some("completed"),
            Some("response.incomplete") => Some("incomplete"),
            _ => Some("failed"),
        };
        self.incomplete_reason = match event
            .pointer("/response/incomplete_details/reason")
            .and_then(Value::as_str)
        {
            Some("max_output_tokens") => Some("max_output_tokens"),
            Some("content_filter") => Some("content_filter"),
            _ => None,
        };
        if let Some(usage) = event
            .get("response")
            .and_then(|response| response.get("usage"))
            .filter(|usage| usage.is_object())
        {
            let reported = Self::from_value(usage);
            self.input_tokens = reported.input_tokens;
            self.output_tokens = reported.output_tokens;
            self.cached_input_tokens = reported.cached_input_tokens;
            self.reasoning_output_tokens = reported.reasoning_output_tokens;
        }
    }

    pub fn known(self) -> bool {
        self.input_tokens.is_some() && self.output_tokens.is_some()
    }
}

#[cfg(test)]
#[path = "tests/reported_usage_test.rs"]
mod tests;
