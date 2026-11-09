//! Account commands (#263 P2) in the web UI: provider keys for this process (`/providers`,
//! `/login`, `/logout`) and thread `/archive` / `/delete`.
//!
//! A `/login` key lives only in the model pool's memory. No response, log line, thread
//! log or file ever holds it: the routes answer with [`ProvidersView`], which says where
//! each key comes from but never the key.

use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, SharedState};
use crate::agent::{
    DeleteError, DeleteInput, DeletedThread, StoreError, ThreadHeader, ThreadLifecycle, ThreadStore,
};
use crate::error::BackendError;
use crate::llm::{ModelChoice, ModelPool, Provider, ProviderKeyState};

/// What the providers view says about key handling.
pub const KEY_NOTE: &str = "A /login key is kept in memory for this Connor process only: it is never written to disk, logged or shown again, and it is gone when Connor stops. Environment keys cannot be cleared from here.";

/// One provider in `/providers` (`GET /api/agent/providers`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    #[serde(flatten)]
    pub key: ProviderKeyState,
    /// Curated model ids (any other id of the provider works too).
    pub models: Vec<String>,
    /// The server's default model is on this provider.
    pub is_default: bool,
}

/// `GET /api/agent/providers` and the answer of the key routes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProvidersView {
    pub providers: Vec<ProviderView>,
    /// The server's model (`CONNOR_PROVIDER` / `CONNOR_MODEL`), when its provider has a key.
    pub default: Option<ModelChoice>,
    pub note: &'static str,
}

impl ProvidersView {
    /// Shared by the route and `connor tui`.
    pub fn new(pool: &ModelPool, default: Option<ModelChoice>) -> Self {
        let providers = pool
            .key_states()
            .into_iter()
            .map(|key| ProviderView {
                models: key
                    .provider
                    .curated_models()
                    .iter()
                    .map(|m| (*m).to_string())
                    .collect(),
                is_default: default.as_ref().is_some_and(|d| d.provider == key.provider),
                key,
            })
            .collect();
        Self {
            providers,
            default,
            note: KEY_NOTE,
        }
    }

    /// Lines for a text view (`/providers` in the terminal UI).
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for p in &self.providers {
            let source = match (p.key.session_key, p.key.env_key, p.key.available) {
                (true, true, _) => format!("/login key (replaces {})", p.key.key_var),
                (true, false, _) => "/login key".to_string(),
                (false, true, _) => format!("{} (environment)", p.key.key_var),
                (false, false, true) => "configured client".to_string(),
                (false, false, false) => format!("no key (set {} or /login)", p.key.key_var),
            };
            let default = if p.is_default {
                " · server default"
            } else {
                ""
            };
            lines.push(format!("{:<11} {source}{default}", p.key.provider.as_str()));
            if p.key.available {
                lines.push(format!("            models: {}", p.models.join(", ")));
            }
        }
        lines.push(String::new());
        match &self.default {
            Some(choice) => lines.push(format!("Default model: {}", choice.label())),
            None => lines.push("Default model: none (its provider has no key)".to_string()),
        }
        lines.push(String::new());
        lines.push(self.note.to_string());
        lines
    }
}

/// `POST /api/agent/providers/{provider}/key`. The key is never sent back.
#[derive(Deserialize)]
pub struct ProviderKeyBody {
    pub key: String,
}

/// `POST /api/agent/threads/{id}/archive`.
#[derive(Deserialize)]
pub struct ArchiveBody {
    pub archived: bool,
}

/// `POST /api/agent/threads/{id}/delete`.
#[derive(Deserialize)]
pub struct DeleteBody {
    #[serde(default)]
    pub force: bool,
}

/// The answer of `POST /api/agent/threads/{id}/delete`.
#[derive(Debug, Serialize)]
pub struct DeleteResponse {
    #[serde(flatten)]
    pub deleted: DeletedThread,
    pub notice: String,
}

impl RouteHelpers {
    /// The routes of this file, merged into `/api`.
    pub(super) fn account_routes() -> Router<Arc<SharedState>> {
        Router::new()
            .route("/agent/providers", get(Self::list_agent_providers))
            .route(
                "/agent/providers/{provider}/key",
                post(Self::set_provider_key).delete(Self::clear_provider_key),
            )
            .route(
                "/agent/threads/{id}/archive",
                post(Self::archive_agent_thread),
            )
            .route(
                "/agent/threads/{id}/delete",
                post(Self::delete_agent_thread),
            )
    }

    async fn list_agent_providers(State(state): State<Arc<SharedState>>) -> Json<ProvidersView> {
        Json(Self::providers_view(&state))
    }

    /// Keeps `key` in memory for `provider`; threads use it from their next request.
    async fn set_provider_key(
        State(state): State<Arc<SharedState>>,
        AxumPath(provider): AxumPath<String>,
        Json(body): Json<ProviderKeyBody>,
    ) -> Result<Json<ProvidersView>, BackendError> {
        let ProviderKeyBody { key } = body;
        let provider = Self::key_provider(&provider)?;
        state
            .models
            .set_session_key(provider, &key)
            .map_err(|err| BackendError::BadRequest {
                reason: err.to_string(),
            })?;
        Ok(Json(Self::providers_view(&state)))
    }

    /// Forgets the `/login` key of `provider`. An environment key stays.
    async fn clear_provider_key(
        State(state): State<Arc<SharedState>>,
        AxumPath(provider): AxumPath<String>,
    ) -> Result<Json<ProvidersView>, BackendError> {
        let provider = Self::key_provider(&provider)?;
        state.models.clear_session_key(provider);
        Ok(Json(Self::providers_view(&state)))
    }

    async fn archive_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<ArchiveBody>,
    ) -> Result<Json<ThreadHeader>, BackendError> {
        let ArchiveBody { archived } = body;
        let root = Self::canonical_root(&state)?;
        let _writer = ThreadStore::new(&root)
            .lock(&id)
            .map_err(Self::store_error)?;
        let header = ThreadLifecycle::archive(&root, &id, archived).map_err(Self::store_error)?;
        Ok(Json(header))
    }

    /// Deletes the thread log and its worktree folder (the branch stays). Waits for a run
    /// of the thread to end.
    async fn delete_agent_thread(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
        Json(body): Json<DeleteBody>,
    ) -> Result<Json<DeleteResponse>, BackendError> {
        let DeleteBody { force } = body;
        let lock = state.agent_lock(&id).await;
        let _guard = lock.lock().await;
        let root = Self::canonical_root(&state)?;
        let _writer = ThreadStore::new(&root)
            .lock(&id)
            .map_err(Self::store_error)?;
        let (dir, thread) = (root.clone(), id.clone());
        let deleted = Self::off_loop(move || {
            ThreadLifecycle::delete(DeleteInput {
                root: &dir,
                id: &thread,
                force,
            })
        })
        .await?
        .map_err(Self::delete_error)?;
        let notice = deleted.notice();
        Ok(Json(DeleteResponse { deleted, notice }))
    }

    fn providers_view(state: &SharedState) -> ProvidersView {
        ProvidersView::new(&state.models, Self::default_choice(state))
    }

    fn key_provider(raw: &str) -> Result<Provider, BackendError> {
        Provider::parse(raw).ok_or_else(|| BackendError::NotFound {
            item: format!("provider `{raw}` (use anthropic, openai or openrouter)"),
        })
    }

    fn delete_error(err: DeleteError) -> BackendError {
        match err {
            DeleteError::Store(StoreError::NotFound { id }) => BackendError::NotFound {
                item: format!("agent thread {id}"),
            },
            DeleteError::Store(other) => Self::store_error(other),
            DeleteError::Worktree(other) => Self::worktree_error(other),
            DeleteError::Delegated { .. } => BackendError::BadRequest {
                reason: err.to_string(),
            },
            DeleteError::Dirty { .. } => BackendError::Conflict {
                reason: err.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::tests::{call, repo, scripted};
    use super::*;

    const SECRET: &str = "sk-test-123";

    fn git(root: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn git_repo() -> std::path::PathBuf {
        let root = repo();
        std::fs::write(root.join("f.txt"), "hello\n").unwrap();
        git(&root, &["init", "-q"]);
        git(&root, &["config", "user.email", "t@t"]);
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "base"]);
        root.canonicalize().unwrap()
    }

    fn provider<'a>(view: &'a Value, name: &str) -> &'a Value {
        view["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["provider"] == name)
            .unwrap()
    }

    #[tokio::test]
    async fn login_keys_are_usable_and_never_come_back() {
        let root = repo();
        let state = SharedState::new(root.clone(), scripted(&[]));
        let (status, view) = call(Arc::clone(&state), "GET", "/api/agent/providers", None).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(provider(&view, "openai")["available"], false);
        assert_eq!(provider(&view, "anthropic")["isDefault"], true);

        let (status, view) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/providers/openai/key",
            Some(json!({ "key": SECRET })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{view}");
        let openai = provider(&view, "openai");
        assert_eq!(openai["sessionKey"], true);
        assert_eq!(openai["available"], true);
        assert_eq!(openai["keyVar"], "OPENAI_API_KEY");
        assert!(
            view["note"]
                .as_str()
                .unwrap()
                .contains("never written to disk")
        );

        // The key is usable at once: a thread on openai can be created.
        let (status, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "g", "provider": "openai", "worktree": false })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{created}");
        let (_, models) = call(Arc::clone(&state), "GET", "/api/agent/models", None).await;
        let (_, threads) = call(Arc::clone(&state), "GET", "/api/agent/threads", None).await;
        let (_, listed) = call(Arc::clone(&state), "GET", "/api/agent/providers", None).await;
        let id = created["id"].as_str().unwrap();
        let (_, opened) = call(
            Arc::clone(&state),
            "GET",
            &format!("/api/agent/threads/{id}"),
            None,
        )
        .await;
        for body in [&view, &created, &models, &threads, &listed, &opened] {
            assert!(!body.to_string().contains(SECRET), "{body}");
        }
        let log = std::fs::read_to_string(root.join(format!(".connor-state/threads/{id}.jsonl")))
            .unwrap();
        assert!(!log.contains(SECRET));

        // A bad key is refused without echoing it.
        let (status, err) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/providers/openai/key",
            Some(json!({ "key": "sk-test 456" })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(!err.to_string().contains("sk-test 456"), "{err}");
        let (status, _) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/providers/gemini/key",
            Some(json!({ "key": SECRET })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);

        let (status, view) = call(
            Arc::clone(&state),
            "DELETE",
            "/api/agent/providers/openai/key",
            None,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(provider(&view, "openai")["sessionKey"], false);
        assert_eq!(provider(&view, "openai")["available"], false);
    }

    #[tokio::test]
    async fn a_login_key_makes_the_configured_default_usable() {
        let state = SharedState::new(repo(), Err("no key".to_string()));
        let (_, models) = call(Arc::clone(&state), "GET", "/api/agent/models", None).await;
        assert_eq!(models["default"], Value::Null);
        // The configured default comes from the environment of the test run.
        let Ok(settings) = crate::llm::ModelSettings::from_env() else {
            return;
        };
        state
            .models
            .set_session_key(settings.provider, SECRET)
            .unwrap();
        let (_, models) = call(Arc::clone(&state), "GET", "/api/agent/models", None).await;
        assert_eq!(models["default"]["provider"], settings.provider.as_str());
        let (status, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "g", "worktree": false })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{created}");
        assert_eq!(created["provider"], settings.provider.as_str());
    }

    #[tokio::test]
    async fn archive_and_delete_routes() {
        let root = git_repo();
        let state = SharedState::new(root.clone(), scripted(&[]));
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "g" })),
        )
        .await;
        let id = created["id"].as_str().unwrap().to_string();
        let path = created["worktree"]["path"].as_str().unwrap().to_string();

        let (status, header) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/archive"),
            Some(json!({ "archived": true })),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{header}");
        assert_eq!(header["archived"], true);
        let (_, threads) = call(Arc::clone(&state), "GET", "/api/agent/threads", None).await;
        assert_eq!(threads[0]["archived"], true);
        let (_, header) = call(
            Arc::clone(&state),
            "POST",
            &format!("/api/agent/threads/{id}/archive"),
            Some(json!({ "archived": false })),
        )
        .await;
        assert_eq!(header.get("archived"), None, "false is left out");

        std::fs::write(root.join(&path).join("new.txt"), "x\n").unwrap();
        let uri = format!("/api/agent/threads/{id}/delete");
        let delete = |force: bool| {
            call(
                Arc::clone(&state),
                "POST",
                &uri,
                Some(json!({ "force": force })),
            )
        };
        let (status, err) = delete(false).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{err}");
        assert!(root.join(&path).exists());
        let (status, done) = delete(true).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{done}");
        assert!(done["notice"].as_str().unwrap().contains("is kept"));
        assert!(!root.join(&path).exists());
        let (status, _) = delete(false).await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_thread_open_in_another_process_is_a_conflict() {
        let root = git_repo();
        let state = SharedState::new(root.clone(), scripted(&[]));
        let (_, created) = call(
            Arc::clone(&state),
            "POST",
            "/api/agent/threads",
            Some(json!({ "scope": ".", "goal": "g" })),
        )
        .await;
        let id = created["id"].as_str().unwrap().to_string();
        let archive = format!("/api/agent/threads/{id}/archive");
        let body = json!({ "archived": true });
        let held = ThreadStore::new(&root.canonicalize().unwrap())
            .lock(&id)
            .unwrap();
        let (status, err) = call(Arc::clone(&state), "POST", &archive, Some(body.clone())).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{err}");
        assert!(err.to_string().contains("open in another process"), "{err}");
        drop(held);
        let (status, header) = call(Arc::clone(&state), "POST", &archive, Some(body)).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{header}");
    }
}
