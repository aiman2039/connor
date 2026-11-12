//! The plan the user writes or changes in the UI (`PUT /api/agent/threads/{id}/proposal`).
//! The agent's own plan comes from the `propose_plan` tool; both are the thread's
//! `proposal`. The next message to the agent starts with the user's plan.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use serde_json::Value;

use super::super::agent::{AgentInput, AgentThreadView};
use super::super::{RouteHelpers, SharedState};
use crate::agent::{AgentThread, PlanPreview, ProposalHelpers};
use crate::error::BackendError;

impl RouteHelpers {
    /// Saves the plan the user wrote (the `PlanProposal` shape; a step may name no file
    /// yet, or a folder). An empty step list clears it. Refused during a run.
    pub(in crate::routes) async fn save_agent_proposal(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<Value>,
    ) -> Result<Json<AgentThreadView>, BackendError> {
        let proposal =
            ProposalHelpers::parse_user(&body).map_err(|reason| BackendError::BadRequest {
                reason: reason.replace("`propose_plan` input", "plan"),
            })?;
        let mut open = Self::open_thread(&state, &id).await?;
        open.thread.proposal = proposal;
        open.store.save(&mut open.thread, open.saved)?;
        Ok(Json(Self::view(&open.root, &open.header, &open.thread)))
    }

    /// The plan part of what approving passes to the agent: the plan as it reads it, and the
    /// note the approval message starts with (when the user changed the plan).
    pub(in crate::routes) async fn preview_agent_proposal(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<PlanPreview>, BackendError> {
        let (_, _, thread) = Self::read_thread(&state, &id)?;
        let proposal = thread
            .proposal
            .as_ref()
            .ok_or_else(|| BackendError::BadRequest {
                reason: "this thread has no plan".to_string(),
            })?;
        Ok(Json(ProposalHelpers::preview(proposal)))
    }

    /// A message to the agent after the user changed the plan starts with the plan.
    pub(super) fn with_user_plan(thread: &mut AgentThread, input: AgentInput) -> AgentInput {
        match input {
            AgentInput::Message { text, images } => match ProposalHelpers::take_user_note(thread) {
                Some(note) => AgentInput::Message {
                    text: format!("{note}\n\n{text}"),
                    images,
                },
                None => AgentInput::Message { text, images },
            },
            other => other,
        }
    }
}
