use crate::ReportedUsage;
use serde_json::{Value, json};

/// Input for [`ResponsesAccumulator::chat_chunk`].
pub struct ChatChunkInput<'a> {
    pub delta: Option<&'a str>,
    pub first: bool,
    pub finish: bool,
}

/// Input for [`ResponsesAccumulator::tool_call_chunk`].
pub struct ToolCallChunkInput<'a> {
    pub call: &'a ToolCall,
    pub first: bool,
    pub arguments: Option<&'a str>,
    pub include_role: bool,
}

/// One tool call assembled from the Responses stream.
#[derive(Clone, Debug, Default)]
pub struct ToolCall {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub arguments: String,
    /// Whether argument fragments were streamed for this call.
    pub streamed: bool,
}

impl ToolCall {
    fn as_message(&self) -> Value {
        json!({
            "id": self.id,
            "type": "function",
            "function": { "name": self.name, "arguments": self.arguments },
        })
    }

    /// The `tool_calls` delta for a streaming chunk. `first` carries the id
    /// and name; subsequent chunks carry argument fragments.
    fn as_delta(&self, first: bool, arguments: Option<&str>) -> Value {
        let mut function = json!({ "arguments": arguments.unwrap_or("") });
        if first {
            function["name"] = json!(self.name);
        }
        let mut call = json!({ "index": self.index, "function": function });
        if first {
            call["id"] = json!(self.id);
            call["type"] = json!("function");
        }
        call
    }
}

/// How the upstream closed the Responses stream, when it did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResponseTerminal {
    Completed,
    Incomplete,
    Failed,
}

/// One content block in first-seen order: a text run, or the tool call at
/// the given index in [`ResponsesAccumulator::tool_calls`]. Text deltas
/// merge into the accumulator's single `text` string, which loses the
/// interleaving; surfaces that emit per-block content (the Anthropic
/// facade) render these instead.
#[derive(Clone, Debug)]
pub enum ContentSegment {
    Text(String),
    Tool(usize),
}

/// Accumulates a Codex Responses SSE stream into the fields an OpenAI
/// response needs.
#[derive(Default)]
pub struct ResponsesAccumulator {
    pub reported_usage: ReportedUsage,
    pub model: Option<String>,
    pub created: Option<i64>,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub segments: Vec<ContentSegment>,
    /// Refusal text from `response.refusal.delta` events, or from refusal
    /// parts of output message items when no delta arrived.
    pub refusal: String,
    pub failed: bool,
    pub incomplete_reason: Option<String>,
    /// Whether any text or refusal delta arrived. Then output message
    /// items only repeat streamed content and are not read.
    content_delta_seen: bool,
    /// Output message item ids already read, so `output_item.done` and the
    /// terminal `output` array do not add the same text twice.
    message_items: std::collections::HashSet<String>,
    /// Text and refusal read from output message items and not yet sent
    /// to a streaming client.
    unstreamed_text: String,
    unstreamed_refusal: String,
    terminal: Option<ResponseTerminal>,
    response_id: Option<String>,
    tool_index_by_item: std::collections::HashMap<String, usize>,
    /// Stable id fallback so streamed chunks share one id when the upstream
    /// created event has not arrived yet.
    fallback_id: std::sync::OnceLock<String>,
}

impl ResponsesAccumulator {
    /// The upstream Responses id, used to build stable client ids and to
    /// index the archived response for `GET /v1/responses/{id}`.
    pub fn response_id(&self) -> Option<&str> {
        self.response_id.as_deref()
    }

    fn id_suffix(&self) -> String {
        if let Some(id) = &self.response_id {
            return id.clone();
        }
        self.fallback_id
            .get_or_init(|| uuid::Uuid::new_v4().to_string())
            .clone()
    }

    /// True when the upstream reported a failure.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// A completed or incomplete terminal event. A failure, or a clean EOF
    /// with no terminal event, is not a successful compatibility response.
    pub fn successful_terminal(&self) -> bool {
        matches!(
            self.terminal,
            Some(ResponseTerminal::Completed | ResponseTerminal::Incomplete)
        )
    }

    fn note_terminal(&mut self, terminal: ResponseTerminal) {
        if self.terminal == Some(ResponseTerminal::Failed) {
            return;
        }
        self.terminal = Some(terminal);
    }

    /// A successful terminal needs a response object whose `status` matches
    /// the event. Anything else is a protocol failure and overrides an
    /// earlier success. A failure is not downgraded by a later success.
    fn note_terminal_response(&mut self, kind: &str, response: Option<&Value>) {
        let Some(response) = response.filter(|response| response.is_object()) else {
            self.reject_terminal();
            return;
        };
        self.capture_response(response);
        let status = response.get("status").and_then(Value::as_str);
        match (kind, status) {
            ("response.completed", Some("completed")) => {
                self.note_terminal(ResponseTerminal::Completed);
            }
            ("response.incomplete", Some("incomplete")) => {
                self.incomplete_reason = response
                    .get("incomplete_details")
                    .and_then(|details| details.get("reason"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.note_terminal(ResponseTerminal::Incomplete);
            }
            _ => self.reject_terminal(),
        }
    }

    fn reject_terminal(&mut self) {
        self.failed = true;
        self.terminal = Some(ResponseTerminal::Failed);
    }

    /// Feeds one parsed SSE `data:` payload.
    pub fn ingest(&mut self, event: &Value) {
        self.reported_usage.observe_event(event);
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response.created" => {
                if let Some(response) = event
                    .get("response")
                    .filter(|response| response.is_object())
                {
                    self.capture_response(response);
                }
            }
            "response.completed" | "response.incomplete" => {
                self.note_terminal_response(kind, event.get("response"));
            }
            "response.output_text.delta" => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    self.content_delta_seen = true;
                    self.push_text(delta);
                }
            }
            "response.refusal.delta" => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    self.content_delta_seen = true;
                    self.push_refusal(delta);
                }
            }
            "response.output_item.added" | "response.output_item.done" => {
                if let Some(item) = event.get("item") {
                    self.observe_tool_item(item);
                    self.observe_message_item(item);
                }
            }
            "response.function_call_arguments.delta" => {
                if let (Some(item_id), Some(delta)) = (
                    event.get("item_id").and_then(Value::as_str),
                    event.get("delta").and_then(Value::as_str),
                ) {
                    self.append_arguments(item_id, delta);
                }
            }
            "response.failed" | "error" => {
                self.failed = true;
                self.terminal = Some(ResponseTerminal::Failed);
            }
            _ => {}
        }
    }

    fn capture_response(&mut self, response: &Value) {
        if let Some(id) = response.get("id").and_then(Value::as_str) {
            self.response_id = Some(id.to_string());
        }
        if let Some(model) = response.get("model").and_then(Value::as_str) {
            self.model = Some(model.to_string());
        }
        if let Some(created) = response.get("created_at").and_then(Value::as_i64) {
            self.created = Some(created);
        }
        // The completed payload is authoritative for tool-call arguments.
        // Its message items carry the text when no delta streamed it.
        if let Some(output) = response.get("output").and_then(Value::as_array) {
            for item in output {
                self.observe_tool_item(item);
                self.observe_message_item(item);
            }
        }
    }

    /// Appends text, extending the open text run. Text after a tool call
    /// starts a new run, so block order survives.
    fn push_text(&mut self, text: &str) {
        self.text.push_str(text);
        self.push_segment_text(text);
    }

    /// Appends refusal text. Chat keeps it in its own `refusal` field; the
    /// segments carry it as text, as Anthropic reports a refusal.
    fn push_refusal(&mut self, refusal: &str) {
        self.refusal.push_str(refusal);
        self.push_segment_text(refusal);
    }

    fn push_segment_text(&mut self, text: &str) {
        match self.segments.last_mut() {
            Some(ContentSegment::Text(run)) => run.push_str(text),
            _ => self.segments.push(ContentSegment::Text(text.to_string())),
        }
    }

    /// Reads an assistant `message` output item when no content delta
    /// arrived: some upstreams send the text only in `output_item.done` or
    /// in the terminal `output` array. Each item id is read once.
    fn observe_message_item(&mut self, item: &Value) {
        if self.content_delta_seen || item.get("type").and_then(Value::as_str) != Some("message") {
            return;
        }
        let Some(parts) = item.get("content").and_then(Value::as_array) else {
            return;
        };
        let mut text = String::new();
        let mut refusal = String::new();
        for part in parts {
            match part.get("type").and_then(Value::as_str) {
                Some("output_text") => {
                    text.push_str(part.get("text").and_then(Value::as_str).unwrap_or(""));
                }
                Some("refusal") => {
                    refusal.push_str(part.get("refusal").and_then(Value::as_str).unwrap_or(""));
                }
                _ => {}
            }
        }
        if text.is_empty() && refusal.is_empty() {
            return;
        }
        match item.get("id").and_then(Value::as_str) {
            Some(id) => {
                if !self.message_items.insert(id.to_string()) {
                    return;
                }
            }
            // Without an id, only the first sighting counts.
            None if !self.text.is_empty() || !self.refusal.is_empty() => return,
            None => {}
        }
        if !text.is_empty() {
            self.push_text(&text);
            self.unstreamed_text.push_str(&text);
        }
        if !refusal.is_empty() {
            self.push_refusal(&refusal);
            self.unstreamed_refusal.push_str(&refusal);
        }
    }

    /// Text read from output message items that no streaming client has
    /// received yet. Each call drains it.
    pub fn take_unstreamed_text(&mut self) -> Option<String> {
        (!self.unstreamed_text.is_empty()).then(|| std::mem::take(&mut self.unstreamed_text))
    }

    /// Refusal text read from output message items that no streaming
    /// client has received yet. Each call drains it.
    pub fn take_unstreamed_refusal(&mut self) -> Option<String> {
        (!self.unstreamed_refusal.is_empty()).then(|| std::mem::take(&mut self.unstreamed_refusal))
    }

    /// Records a `function_call` output item, merging with any streamed
    /// arguments so `response.completed` never duplicates a call.
    fn observe_tool_item(&mut self, item: &Value) {
        if item.get("type").and_then(Value::as_str) != Some("function_call") {
            return;
        }
        let id = item
            .get("call_id")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            return;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let arguments = item
            .get("arguments")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let item_id = item.get("id").and_then(Value::as_str).map(str::to_owned);
        let index = if let Some(index) = self.tool_calls.iter().position(|call| call.id == id) {
            index
        } else {
            let index = self.tool_calls.len();
            self.tool_calls.push(ToolCall {
                index,
                id: id.clone(),
                name: name.clone(),
                arguments: String::new(),
                streamed: false,
            });
            // First sighting fixes the block order; later sightings (args
            // deltas, `done`, the terminal output array) only fill in data.
            self.segments.push(ContentSegment::Tool(index));
            index
        };
        let call = &mut self.tool_calls[index];
        if call.name.is_empty() {
            call.name = name;
        }
        if let Some(arguments) = arguments {
            call.arguments = arguments;
        }
        if let Some(item_id) = item_id {
            self.tool_index_by_item.insert(item_id, index);
        }
    }

    /// Appends a streamed argument fragment; returns the call index.
    pub fn append_arguments(&mut self, item_id: &str, delta: &str) -> Option<usize> {
        let index = *self.tool_index_by_item.get(item_id)?;
        if let Some(call) = self.tool_calls.get_mut(index) {
            call.arguments.push_str(delta);
            call.streamed = true;
            Some(index)
        } else {
            None
        }
    }

    /// Returns a call's full arguments when they arrived only in
    /// `response.output_item.done` (no delta events), so streaming clients
    /// still receive them. Marks the call streamed.
    pub fn take_unstreamed_arguments(&mut self, item_id: &str) -> Option<(ToolCall, String)> {
        let index = *self.tool_index_by_item.get(item_id)?;
        let call = self.tool_calls.get_mut(index)?;
        if call.streamed || call.arguments.is_empty() {
            return None;
        }
        call.streamed = true;
        Some((call.clone(), call.arguments.clone()))
    }

    /// The tool-call index for an upstream output item id.
    pub fn tool_index(&self, item_id: &str) -> Option<usize> {
        self.tool_index_by_item.get(item_id).copied()
    }

    /// The OpenAI finish reason. A truncation wins over tool calls, as
    /// OpenAI reports it: a call cut by the output limit carries partial
    /// arguments, and `tool_calls` would tell the client to execute it.
    pub fn finish_reason(&self) -> &'static str {
        match self.incomplete_reason.as_deref() {
            Some("max_output_tokens") => "length",
            Some("content_filter") => "content_filter",
            _ if !self.tool_calls.is_empty() => "tool_calls",
            _ => "stop",
        }
    }

    /// The truncation stop for an incomplete response, regardless of any
    /// tool calls the model completed before the cut. An unknown
    /// incomplete reason reads as `stop` here, while
    /// [`Self::finish_reason`] lets tool calls win over it.
    pub fn truncated_reason(&self) -> Option<&'static str> {
        match self.incomplete_reason.as_deref() {
            Some("max_output_tokens") => Some("length"),
            Some("content_filter") => Some("content_filter"),
            Some(_) => Some("stop"),
            None => None,
        }
    }

    /// Reported input tokens, the same value the ledger stores.
    pub fn input_tokens(&self) -> Option<i64> {
        self.reported_usage.input_tokens
    }

    /// Reported output tokens, the same value the ledger stores.
    pub fn output_tokens(&self) -> Option<i64> {
        self.reported_usage.output_tokens
    }

    /// The OpenAI `usage` object, built from [`Self::reported_usage`] so
    /// the client sees the numbers the ledger stores. `null` when input or
    /// output is unknown: the spec needs integer counters, and a guessed
    /// or stale count would look like a real one. Detail counts appear
    /// only when reported; they are already inside the totals.
    pub fn usage(&self) -> Value {
        let reported = &self.reported_usage;
        let (Some(prompt), Some(completion)) = (reported.input_tokens, reported.output_tokens)
        else {
            return Value::Null;
        };
        let mut usage = json!({
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt.saturating_add(completion),
        });
        if let Some(cached_tokens) = reported.cached_input_tokens {
            usage["prompt_tokens_details"] = json!({ "cached_tokens": cached_tokens });
        }
        if let Some(reasoning_tokens) = reported.reasoning_output_tokens {
            usage["completion_tokens_details"] = json!({ "reasoning_tokens": reasoning_tokens });
        }
        usage
    }

    /// Non-streaming `chat.completion`.
    pub fn to_chat_completion(&self, fallback_model: &str) -> Value {
        let content =
            if self.text.is_empty() && (!self.tool_calls.is_empty() || !self.refusal.is_empty()) {
                Value::Null
            } else {
                json!(self.text)
            };
        let refusal = if self.refusal.is_empty() {
            Value::Null
        } else {
            json!(self.refusal)
        };
        let mut message = json!({ "role": "assistant", "content": content, "refusal": refusal });
        if !self.tool_calls.is_empty() {
            message["tool_calls"] = json!(
                self.tool_calls
                    .iter()
                    .map(ToolCall::as_message)
                    .collect::<Vec<_>>()
            );
        }
        let body = json!({
            "id": format!("chatcmpl-{}", self.id_suffix()),
            "object": "chat.completion",
            "created": self.created.unwrap_or(0),
            "model": self.model.as_deref().unwrap_or(fallback_model),
            "choices": [{
                "index": 0,
                "message": message,
                "logprobs": Value::Null,
                "finish_reason": self.finish_reason(),
            }],
        });
        self.with_usage(body)
    }

    /// Non-streaming legacy `text_completion`.
    pub fn to_completion(&self, fallback_model: &str) -> Value {
        let body = json!({
            "id": format!("cmpl-{}", self.id_suffix()),
            "object": "text_completion",
            "created": self.created.unwrap_or(0),
            "model": self.model.as_deref().unwrap_or(fallback_model),
            "choices": [{
                "text": self.text,
                "index": 0,
                "logprobs": Value::Null,
                "finish_reason": self.finish_reason(),
            }],
        });
        self.with_usage(body)
    }

    /// Adds `usage` to a buffered body when it is known. The field is
    /// optional in the spec, so an unknown count leaves it out.
    fn with_usage(&self, mut body: Value) -> Value {
        let usage = self.usage();
        if !usage.is_null() {
            body["usage"] = usage;
        }
        body
    }

    /// A streaming `chat.completion.chunk` wrapping a `delta` object.
    pub fn chat_chunk_delta(&self, delta: Value, finish: bool) -> Value {
        json!({
            "id": format!("chatcmpl-{}", self.id_suffix()),
            "object": "chat.completion.chunk",
            "created": self.created.unwrap_or(0),
            "model": self.model.clone().unwrap_or_default(),
            "choices": [{
                "index": 0,
                "delta": delta,
                "logprobs": Value::Null,
                "finish_reason": if finish { json!(self.finish_reason()) } else { Value::Null },
            }],
        })
    }

    /// A streaming `chat.completion.chunk` for one content delta. `first`
    /// emits the assistant role before the first content delta.
    pub fn chat_chunk(&self, input: ChatChunkInput<'_>) -> Option<Value> {
        let ChatChunkInput {
            delta,
            first,
            finish,
        } = input;
        let mut delta = delta.map_or_else(|| json!({}), |text| json!({ "content": text }));
        if first {
            delta["role"] = json!("assistant");
        }
        if !first && delta.as_object().is_some_and(serde_json::Map::is_empty) && !finish {
            return None;
        }
        Some(self.chat_chunk_delta(delta, finish))
    }

    /// A streaming `chat.completion.chunk` for one refusal delta. `first`
    /// emits the assistant role with it.
    pub fn refusal_chunk(&self, refusal: &str, first: bool) -> Value {
        let mut delta = json!({ "refusal": refusal });
        if first {
            delta["role"] = json!("assistant");
        }
        self.chat_chunk_delta(delta, false)
    }

    /// A streaming `chat.completion.chunk` for one tool-call fragment.
    pub fn tool_call_chunk(&self, input: ToolCallChunkInput<'_>) -> Value {
        let ToolCallChunkInput {
            call,
            first,
            arguments,
            include_role,
        } = input;
        let mut delta = json!({ "tool_calls": [call.as_delta(first, arguments)] });
        if include_role {
            delta["role"] = json!("assistant");
        }
        self.chat_chunk_delta(delta, false)
    }

    /// A streaming `text_completion` chunk for one content delta.
    pub fn completion_chunk(&self, delta: &str, finish: bool) -> Value {
        json!({
            "id": format!("cmpl-{}", self.id_suffix()),
            "object": "text_completion",
            "created": self.created.unwrap_or(0),
            "model": self.model.clone().unwrap_or_default(),
            "choices": [{
                "text": delta,
                "index": 0,
                "logprobs": Value::Null,
                "finish_reason": if finish { json!(self.finish_reason()) } else { Value::Null },
            }],
        })
    }
}
