//! A client that returns prepared responses in order and records every request.
//! For tests and offline runs; never calls the network.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use super::{LlmError, Message, ModelDelta, ModelRequest, ModelResponse};

/// What a request looked like when it reached the client.
#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub system: String,
    pub messages: Vec<Message>,
    pub tool_names: Vec<String>,
}

#[derive(Default)]
pub struct ScriptedClient {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<RecordedRequest>>,
    /// The pieces a streamed call sends before its response, one list per call.
    deltas: Mutex<VecDeque<Vec<ModelDelta>>>,
}

impl ScriptedClient {
    pub fn new(responses: Vec<ModelResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            deltas: Mutex::default(),
        }
    }

    /// [`Self::new`], with the pieces each streamed call sends first (in call order).
    pub fn with_deltas(responses: Vec<ModelResponse>, deltas: Vec<Vec<ModelDelta>>) -> Self {
        Self {
            deltas: Mutex::new(deltas.into()),
            ..Self::new(responses)
        }
    }

    pub fn stream(
        &self,
        request: &ModelRequest<'_>,
        on_delta: &mut (dyn FnMut(ModelDelta) + Send),
    ) -> Result<ModelResponse, LlmError> {
        let deltas = self
            .deltas
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_default();
        for delta in deltas {
            on_delta(delta);
        }
        self.complete(request)
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn complete(&self, request: &ModelRequest<'_>) -> Result<ModelResponse, LlmError> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(RecordedRequest {
                system: request.system.to_string(),
                messages: request.messages.to_vec(),
                tool_names: request.tools.iter().map(|t| t.name.clone()).collect(),
            });
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .ok_or_else(|| LlmError::Decode {
                reason: "scripted client has no responses left".to_string(),
            })
    }
}
