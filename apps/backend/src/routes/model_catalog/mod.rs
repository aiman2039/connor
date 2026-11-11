//! `GET /api/agent/models/catalog`: every model each provider with a key offers, from the
//! provider's own list, cached a day (`llm::CatalogCache`); `refresh=true` fetches again.
//! A failed fetch falls back to the last saved list, else to the curated ids.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, SharedState};
use crate::acp::client::CliModelProbe;
use crate::error::BackendError;
use crate::llm::{
    ApiAccount, CatalogCache, CatalogEntry, CatalogModel, ModelCatalog, ProviderInstances,
    SystemHost,
};

/// Saved lists of CLI instances are under `cli:<id>`, like their thread `provider`.
const CLI_PREFIX: &str = "cli:";

/// One provider (or named API instance) and its models.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CatalogProvider {
    /// `openrouter`, or a named API instance `openrouter:work`.
    pub provider: String,
    pub models: Vec<CatalogModel>,
    /// When the list was fetched; absent = the curated ids (never fetched).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub fetched_ms: Option<u64>,
    /// Why the last fetch failed (the list shown is older or curated).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub error: Option<String>,
}

/// `GET /api/agent/models/catalog`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ModelCatalogReply {
    pub providers: Vec<CatalogProvider>,
}

#[derive(Debug, Deserialize)]
pub struct CatalogQuery {
    #[serde(default)]
    pub refresh: bool,
}

impl RouteHelpers {
    pub(super) async fn model_catalog(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<CatalogQuery>,
    ) -> Json<ModelCatalogReply> {
        let accounts: Vec<ApiAccount> = state
            .models
            .available()
            .into_iter()
            .map(ApiAccount::of)
            .chain(state.models.available_instances())
            .collect();
        let cache = CatalogCache::new(&state.workspace_root);
        let saved = cache.read();
        let now = CatalogCache::now_ms();
        let lists = accounts.iter().map(|account| {
            let label = account.label();
            let entry = saved.get(&label).cloned();
            let client = state.models.account_client(account, None);
            async move {
                if let Some(entry) = entry
                    .as_ref()
                    .filter(|e| !query.refresh && CatalogCache::fresh(e, now))
                {
                    return (label, Ok(entry.clone()), None);
                }
                let fetched = match client {
                    Ok(client) => ModelCatalog::fetch(&client).await,
                    Err(err) => Some(Err(err)),
                };
                match fetched {
                    Some(Ok(models)) => {
                        let entry = CatalogEntry {
                            fetched_ms: now,
                            models,
                        };
                        (label, Ok(entry), Some(true))
                    }
                    Some(Err(err)) => (label, Err(err.to_string()), entry.map(|_| false)),
                    None => (label, Err(String::new()), None),
                }
            }
        });
        let results = futures_util::future::join_all(lists).await;
        let mut providers = Vec::with_capacity(results.len());
        for ((label, result, save), account) in results.into_iter().zip(&accounts) {
            let curated = || {
                account
                    .provider
                    .curated_models()
                    .iter()
                    .map(|id| CatalogModel {
                        id: (*id).to_string(),
                        name: None,
                        context: None,
                    })
                    .collect()
            };
            let view = match result {
                Ok(entry) => {
                    if save == Some(true)
                        && let Err(err) = cache.save(&label, entry.clone())
                    {
                        tracing::warn!("model catalog: cannot save: {err}");
                    }
                    CatalogProvider {
                        provider: label,
                        models: entry.models,
                        fetched_ms: Some(entry.fetched_ms),
                        error: None,
                    }
                }
                Err(reason) => {
                    let stale = saved.get(&label).cloned();
                    let error = (!reason.is_empty()).then_some(reason);
                    match stale {
                        Some(entry) => CatalogProvider {
                            provider: label,
                            models: entry.models,
                            fetched_ms: Some(entry.fetched_ms),
                            error,
                        },
                        None => CatalogProvider {
                            provider: label,
                            models: curated(),
                            fetched_ms: None,
                            error,
                        },
                    }
                }
            };
            providers.push(view);
        }
        // CLI instances: only what a refresh saved (starting an adapter is slow).
        providers.extend(
            saved
                .into_iter()
                .filter(|(label, _)| label.starts_with(CLI_PREFIX))
                .map(|(provider, entry)| CatalogProvider {
                    provider,
                    models: entry.models,
                    fetched_ms: Some(entry.fetched_ms),
                    error: None,
                }),
        );
        Json(ModelCatalogReply { providers })
    }

    /// `POST /api/agent/models/cli/{id}/refresh`: starts the instance's adapter, reads the
    /// models its session offers, saves them, and stops the adapter. No prompt is sent.
    pub(super) async fn refresh_cli_models(
        State(state): State<Arc<SharedState>>,
        AxumPath(id): AxumPath<String>,
    ) -> Result<Json<CatalogProvider>, BackendError> {
        let bad = |reason: String| BackendError::BadRequest { reason };
        let instances = ProviderInstances::load().map_err(|err| bad(err.to_string()))?;
        let launch = instances
            .get(&id)
            .ok_or_else(|| bad(format!("no CLI instance `{id}`")))?
            .launch(&SystemHost)
            .map_err(|reason| bad(format!("instance `{id}` is unavailable: {reason}")))?;
        let root = Self::canonical_root(&state)?;
        let models =
            CliModelProbe::run(&launch, &root)
                .await
                .map_err(|err| BackendError::Provider {
                    reason: format!("cannot read the models of `{id}`: {err}"),
                })?;
        let entry = CatalogEntry {
            fetched_ms: CatalogCache::now_ms(),
            models,
        };
        let label = format!("{CLI_PREFIX}{id}");
        if let Err(err) = CatalogCache::new(&state.workspace_root).save(&label, entry.clone()) {
            tracing::warn!("model catalog: cannot save: {err}");
        }
        Ok(Json(CatalogProvider {
            provider: label,
            models: entry.models,
            fetched_ms: Some(entry.fetched_ms),
            error: None,
        }))
    }
}
