//! `/init` in the web UI. `POST /api/init` writes a missing `.connor.md` (no model), or
//! returns a proposal for an existing one from the thread's model (nothing is written).
//! `POST /api/init/apply` writes a proposal the user confirmed.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, STRUCTURED_MAX_TOKENS, SharedState};
use crate::agent::ThreadStore;
use crate::error::BackendError;
use crate::init::{ApplyProposal, InitTarget, RefreshInput, SpecInitHelpers, SpecProposal};
use crate::llm::{JsonAskInput, ModelClient, StructuredHelpers};

#[derive(Debug, Default, Deserialize)]
pub struct InitBody {
    /// The thread whose scope and model to use; without one, the repo root and the
    /// server model.
    #[serde(default)]
    pub thread: Option<String>,
    /// A component folder; absent = the component that holds the scope.
    #[serde(default)]
    pub component: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InitResult {
    /// There was no `.connor.md`; this one was written.
    Created {
        component: String,
        file: String,
        content: String,
    },
    /// The file exists; nothing was written.
    Proposal(SpecProposal),
}

#[derive(Debug, Serialize)]
pub struct AppliedInit {
    pub file: String,
}

/// The thread's scope and model, or the root and the server model.
struct InitPlace {
    scope: String,
    model: Result<(Arc<ModelClient>, String), BackendError>,
}

impl RouteHelpers {
    pub(super) async fn init_spec(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<InitBody>,
    ) -> Result<Json<InitResult>, BackendError> {
        let InitBody { thread, component } = body;
        let place = Self::init_place(&state, thread.as_deref())?;
        let target = {
            let state = Arc::clone(&state);
            let scope = place.scope.clone();
            Self::blocking(move || {
                SpecInitHelpers::target(&state.workspace_root, &scope, component.as_deref())
            })
            .await?
        };
        let uses = {
            let state = Arc::clone(&state);
            let folder = target.component.clone();
            Self::blocking(move || {
                SpecInitHelpers::real_uses(&state.workspace_root, &state.scip, &folder)
            })
            .await?
        };
        if target.existing.is_none() {
            let content = SpecInitHelpers::create(&state.workspace_root, &target, &uses)?;
            let InitTarget {
                component, file, ..
            } = target;
            return Ok(Json(InitResult::Created {
                component,
                file,
                content,
            }));
        }
        let (client, model) = place.model?;
        let input = RefreshInput {
            workspace_root: &state.workspace_root,
            target: &target,
            uses: &uses,
        };
        let ask = SpecInitHelpers::refresh_ask(&input)?;
        let answer = StructuredHelpers::ask_json(&JsonAskInput {
            client: &client,
            model: &model,
            system: &ask.system,
            user: &ask.user,
            schema: &ask.schema,
            max_tokens: STRUCTURED_MAX_TOKENS,
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;
        Ok(Json(InitResult::Proposal(SpecInitHelpers::proposal(
            &input, &answer,
        )?)))
    }

    pub(super) async fn apply_init(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<ApplyProposal>,
    ) -> Result<Json<AppliedInit>, BackendError> {
        let file = SpecInitHelpers::apply(&state.workspace_root, &body)?;
        Ok(Json(AppliedInit { file }))
    }

    fn init_place(state: &SharedState, thread: Option<&str>) -> Result<InitPlace, BackendError> {
        let Some(id) = thread.filter(|t| !t.is_empty()) else {
            return Ok(InitPlace {
                scope: ".".to_string(),
                model: state
                    .model
                    .as_ref()
                    .map(|h| (Arc::clone(&h.client), h.settings.model.clone()))
                    .map_err(|reason| BackendError::BadRequest {
                        reason: format!("no model is configured ({reason})"),
                    }),
            });
        };
        let root = Self::canonical_root(state)?;
        let (header, thread, _) = ThreadStore::new(&root)
            .load(id)
            .map_err(Self::store_error)?;
        Ok(InitPlace {
            scope: thread.scope,
            model: Self::thread_client(state, &header).map(|c| (c, header.model.clone())),
        })
    }

    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, BackendError> + Send + 'static,
    ) -> Result<T, BackendError> {
        tokio::task::spawn_blocking(work)
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("the /init task stopped: {err}"),
            })?
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{call, repo, scripted, write};
    use super::*;

    const SPEC: &str = "# A\n\nOld.\n\n```connor\ncomponent a\n```\n";

    #[tokio::test]
    async fn init_creates_a_missing_spec_without_a_model() {
        let root = repo();
        write(
            &root,
            "b/.connor.jsonc",
            r#"{ "title": "B", "oneLiner": "the b" }"#,
        );
        let state = SharedState::new(root.clone(), Err("no model".to_string()));
        let (status, body) = call(
            Arc::clone(&state),
            "POST",
            "/api/init",
            Some(json!({ "component": "b" })),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["kind"], "created");
        assert_eq!(body["file"], "b/.connor.md");
        let written = std::fs::read_to_string(root.join("b/.connor.md")).unwrap();
        assert_eq!(body["content"], json!(written));
        assert!(
            written.contains("component b\npurpose \"the b\""),
            "{written}"
        );
    }

    #[tokio::test]
    async fn init_proposes_with_the_thread_model_and_applies_on_confirm() {
        let root = repo();
        write(
            &root,
            "a/.connor.jsonc",
            r#"{ "title": "A", "oneLiner": "the a" }"#,
        );
        write(&root, "a/.connor.md", SPEC);
        let answer = r##"{ "before": "# A\n\nDoes a things.\n\n## Notes for agents\n\n- Run the tests.", "after": "" }"##;
        let state = SharedState::new(root.clone(), scripted(&[answer]));
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": "a", "goal": "g", "worktree": false })),
        )
        .await;
        let id = created["id"].as_str().unwrap();
        let (status, proposal) = call(
            Arc::clone(&state),
            "POST",
            "/api/init",
            Some(json!({ "thread": id })),
        )
        .await;
        assert_eq!(status, 200, "{proposal}");
        assert_eq!(proposal["kind"], "proposal");
        assert_eq!(proposal["component"], "a");
        assert!(
            proposal["diff"]
                .as_str()
                .unwrap()
                .contains("+Does a things.")
        );
        // Nothing is written before the user confirms.
        assert_eq!(
            std::fs::read_to_string(root.join("a/.connor.md")).unwrap(),
            SPEC
        );

        let (status, applied) = call(
            Arc::clone(&state),
            "POST",
            "/api/init/apply",
            Some(json!({
                "component": "a",
                "base": proposal["base"],
                "content": proposal["content"],
            })),
        )
        .await;
        assert_eq!(status, 200, "{applied}");
        assert_eq!(applied["file"], "a/.connor.md");
        assert_eq!(
            json!(std::fs::read_to_string(root.join("a/.connor.md")).unwrap()),
            proposal["content"]
        );
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            "/api/init/apply",
            Some(json!({ "component": "a", "base": SPEC, "content": SPEC })),
        )
        .await;
        assert_eq!(status, 409);
    }

    #[tokio::test]
    async fn init_refresh_without_a_model_is_a_400_and_writes_nothing() {
        let root = repo();
        write(
            &root,
            ".connor.md",
            "# Root\n\n```connor\ncomponent .\n```\n",
        );
        let state = SharedState::new(root.clone(), Err("no key".to_string()));
        let (status, body) = call(Arc::clone(&state), "POST", "/api/init", Some(json!({}))).await;
        assert_eq!(status, 400, "{body}");
        assert!(
            body.to_string().contains("no model is configured"),
            "{body}"
        );
    }
}
