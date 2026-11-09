use std::collections::BTreeMap;

use anthropic_compat::{ANTHROPIC_API_VERSION, messages_to_responses};
use credentials::{
    AuthorizeRequest, DeviceFlowConfig, DevicePoll, EndpointKind, ExchangeRequest, Pkce,
    PollRequest, ProviderId, RefreshRequest, StartRequest, account_id, authorize_url,
    browser_flow_config, client_identity, device_flow_config, exchange, poll, refresh, start,
};
use inference_relay::{ByteSink, RelayRequest, send_once};
use openai_compat::{ResponsesAccumulator, SseDecoder, chat_to_responses};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::BackendError;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedProvider {
    pub id: String,
    pub provider: String,
    pub endpoint: String,
    pub auth_kind: String,
    pub account_id: Option<String>,
    pub status: String,
    #[serde(skip_serializing)]
    pub access_token: String,
    #[serde(skip_serializing)]
    pub refresh_token: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingBrowserOAuth {
    pub session_id: String,
    pub provider: ProviderId,
    pub state: String,
    pub code_verifier: String,
    pub authorize_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDeviceOAuth {
    pub session_id: String,
    pub provider: ProviderId,
    pub device_auth_id: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDescriptor {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub supports_responses: bool,
    pub context_window: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLogEntry {
    pub id: String,
    pub timestamp_ms: u64,
    pub model: String,
    pub source: String,
    pub scope_folder: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// True when the token counts are estimates: no model answered this request.
    #[serde(default = "UsageLogEntry::estimated_by_default")]
    pub estimated: bool,
    pub injected_agents_files: Vec<String>,
    pub compiled_system_prompt: String,
}

impl UsageLogEntry {
    /// Entries written before this field existed hold estimates.
    fn estimated_by_default() -> bool {
        true
    }
}

/// Tokens a provider reported for one request, with cached tokens counted inside `input`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportedUsage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

pub struct CompleteBrowserOAuthInput<'a> {
    pub session: &'a PendingBrowserOAuth,
    pub code: &'a str,
    pub client_id: &'a str,
}

pub struct RelayCallInput<'a> {
    pub url: &'a str,
    pub bearer: &'a str,
    pub provider: ProviderId,
    pub body: &'a Value,
}

pub struct RecordUsageInput<'a> {
    pub model: &'a str,
    pub source: &'a str,
    pub scope_folder: &'a str,
    pub compiled_system_prompt: &'a str,
    pub agents_chain: &'a [(String, String, String)],
    /// What the provider reported; `None` when no model answered.
    pub actual: Option<ReportedUsage>,
}

const DEFAULT_OPENAI_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const DEFAULT_CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

#[derive(Default)]
struct VecByteSink {
    bytes: Vec<u8>,
}

impl ByteSink for VecByteSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), std::io::Error> {
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }
}

pub struct ProviderHelpers;

impl ProviderHelpers {
    #[must_use]
    pub fn catalog_models() -> Vec<ModelDescriptor> {
        vec![
            ModelDescriptor {
                id: "openai/gpt-5".to_string(),
                provider: "openai".to_string(),
                name: "GPT-5 (Responses API)".to_string(),
                supports_responses: true,
                context_window: 400_000,
            },
            ModelDescriptor {
                id: "openai/gpt-5-codex".to_string(),
                provider: "openai".to_string(),
                name: "GPT-5 Codex".to_string(),
                supports_responses: true,
                context_window: 400_000,
            },
            ModelDescriptor {
                id: "anthropic/claude-sonnet-4-5".to_string(),
                provider: "anthropic".to_string(),
                name: "Claude Sonnet 4.5 (Messages API 2023-06-01)".to_string(),
                supports_responses: true,
                context_window: 200_000,
            },
            ModelDescriptor {
                id: "anthropic/claude-opus-4-1".to_string(),
                provider: "anthropic".to_string(),
                name: "Claude Opus 4.1".to_string(),
                supports_responses: true,
                context_window: 200_000,
            },
        ]
    }

    pub fn start_browser_oauth(provider: ProviderId) -> Result<PendingBrowserOAuth, BackendError> {
        let config =
            browser_flow_config(provider, EndpointKind::Subscription).ok_or_else(|| {
                BackendError::BadRequest {
                    reason: "Browser OAuth is not available for this provider.".to_string(),
                }
            })?;
        let verifier = Pkce::verifier().map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;
        let challenge = Pkce::challenge(&verifier);
        let state = Uuid::new_v4().to_string();
        let client_id = Self::default_client_id(provider);
        let url = authorize_url(&AuthorizeRequest {
            config: &config,
            authorize_url: config.authorize_url,
            client_id,
            state: &state,
            code_challenge: &challenge,
        });
        Ok(PendingBrowserOAuth {
            session_id: Uuid::new_v4().to_string(),
            provider,
            state,
            code_verifier: verifier,
            authorize_url: url,
        })
    }

    pub async fn complete_browser_oauth(
        input: &CompleteBrowserOAuthInput<'_>,
    ) -> Result<ConnectedProvider, BackendError> {
        let CompleteBrowserOAuthInput {
            session,
            code,
            client_id,
        } = *input;
        let config =
            browser_flow_config(session.provider, EndpointKind::Subscription).ok_or_else(|| {
                BackendError::BadRequest {
                    reason: "Browser OAuth config missing.".to_string(),
                }
            })?;
        let effective_client = if client_id.trim().is_empty() {
            Self::default_client_id(session.provider)
        } else {
            client_id.trim()
        };
        let tokens = exchange(&ExchangeRequest {
            config: &config,
            token_url: config.token_url,
            client_id: effective_client,
            code,
            code_verifier: &session.code_verifier,
            state: &session.state,
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;

        let derived_account = tokens.account_id.or_else(|| {
            account_id(
                session.provider,
                EndpointKind::Subscription,
                &tokens.access_token,
            )
        });

        Ok(ConnectedProvider {
            id: Uuid::new_v4().to_string(),
            provider: session.provider.as_str().to_string(),
            endpoint: EndpointKind::Subscription.as_str().to_string(),
            auth_kind: "oauth_browser".to_string(),
            account_id: derived_account,
            status: "connected".to_string(),
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
        })
    }

    pub async fn start_device_oauth(
        provider: ProviderId,
    ) -> Result<PendingDeviceOAuth, BackendError> {
        let DeviceFlowConfig {
            protocol: _,
            start_url,
            poll_url: _,
            verification_uri,
            redirect_uri: _,
        } = device_flow_config(provider, EndpointKind::Subscription).ok_or_else(|| {
            BackendError::BadRequest {
                reason: "Device OAuth is only supported for OpenAI Codex subscription.".to_string(),
            }
        })?;
        let auth = start(&StartRequest {
            url: start_url,
            client_id: Self::default_client_id(provider),
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;
        Ok(PendingDeviceOAuth {
            session_id: Uuid::new_v4().to_string(),
            provider,
            device_auth_id: auth.device_auth_id,
            user_code: auth.user_code,
            verification_uri: verification_uri.to_string(),
            interval: auth.interval,
        })
    }

    pub async fn poll_device_oauth(
        pending: &PendingDeviceOAuth,
    ) -> Result<Option<ConnectedProvider>, BackendError> {
        let device_cfg = device_flow_config(pending.provider, EndpointKind::Subscription)
            .ok_or_else(|| BackendError::BadRequest {
                reason: "Device flow config missing.".to_string(),
            })?;
        let browser_cfg = browser_flow_config(pending.provider, EndpointKind::Subscription)
            .ok_or_else(|| BackendError::BadRequest {
                reason: "Token endpoint config missing.".to_string(),
            })?;
        let outcome = poll(&PollRequest {
            poll_url: device_cfg.poll_url,
            token_url: browser_cfg.token_url,
            client_id: Self::default_client_id(pending.provider),
            redirect_uri: device_cfg.redirect_uri,
            device_auth_id: &pending.device_auth_id,
            user_code: &pending.user_code,
            interval_seconds: pending.interval,
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;
        match outcome {
            DevicePoll::Pending { .. } => Ok(None),
            DevicePoll::Authorized(tokens) => {
                let derived_account = account_id(
                    pending.provider,
                    EndpointKind::Subscription,
                    &tokens.access_token,
                );
                Ok(Some(ConnectedProvider {
                    id: Uuid::new_v4().to_string(),
                    provider: pending.provider.as_str().to_string(),
                    endpoint: EndpointKind::Subscription.as_str().to_string(),
                    auth_kind: "oauth_device".to_string(),
                    account_id: derived_account,
                    status: "connected".to_string(),
                    access_token: tokens.access_token,
                    refresh_token: tokens.refresh_token,
                }))
            }
        }
    }

    pub async fn refresh_connection(
        conn: &ConnectedProvider,
    ) -> Result<ConnectedProvider, BackendError> {
        let provider: ProviderId = conn
            .provider
            .parse()
            .map_err(|_| BackendError::BadRequest {
                reason: "Unknown provider id.".to_string(),
            })?;
        let refresh_tok =
            conn.refresh_token
                .as_deref()
                .ok_or_else(|| BackendError::BadRequest {
                    reason: "Connection has no refresh token.".to_string(),
                })?;
        let config =
            browser_flow_config(provider, EndpointKind::Subscription).ok_or_else(|| {
                BackendError::BadRequest {
                    reason: "Browser flow config missing.".to_string(),
                }
            })?;
        let tokens = refresh(&RefreshRequest {
            config: &config,
            token_url: config.token_url,
            client_id: Self::default_client_id(provider),
            refresh_token: refresh_tok,
        })
        .await
        .map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;
        Ok(ConnectedProvider {
            id: conn.id.clone(),
            provider: conn.provider.clone(),
            endpoint: conn.endpoint.clone(),
            auth_kind: conn.auth_kind.clone(),
            account_id: conn.account_id.clone(),
            status: "connected".to_string(),
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token.or_else(|| conn.refresh_token.clone()),
        })
    }

    /// Validates and translates either an OpenAI Chat Completions payload or an Anthropic Messages
    /// payload into the canonical Codex Responses wire shape using `openai-compat` and `anthropic-compat`.
    pub fn normalize_to_responses_wire(
        provider: ProviderId,
        raw_body: &Value,
    ) -> Result<Value, BackendError> {
        match provider {
            ProviderId::OpenAi => {
                chat_to_responses(raw_body).map_err(|err| BackendError::BadRequest {
                    reason: err.to_string(),
                })
            }
            ProviderId::Anthropic => {
                messages_to_responses(raw_body).map_err(|err| BackendError::BadRequest {
                    reason: err.to_string(),
                })
            }
        }
    }

    /// Executes a single streaming relay request via `inference-relay` and decodes SSE via `openai-compat`.
    pub async fn relay_responses_call(input: &RelayCallInput<'_>) -> Result<String, BackendError> {
        let RelayCallInput {
            url,
            bearer,
            provider,
            body,
        } = *input;
        let mut header_pairs: Vec<(&str, &str)> = Vec::new();
        if let Some(identity) = client_identity(provider, EndpointKind::Subscription) {
            header_pairs.push(("user-agent", identity.user_agent));
        }
        if provider == ProviderId::Anthropic {
            header_pairs.push(("anthropic-version", ANTHROPIC_API_VERSION));
        }
        let body_bytes = serde_json::to_vec(body).map_err(|err| BackendError::Provider {
            reason: err.to_string(),
        })?;
        let auth_header = format!("Bearer {bearer}");
        let req = RelayRequest {
            url,
            method: "POST",
            headers: &header_pairs,
            body: &body_bytes,
            authorization: &auth_header,
        };
        let mut client_sink = VecByteSink::default();
        let mut capture_sink = VecByteSink::default();
        send_once(&req, &mut client_sink, &mut capture_sink)
            .await
            .map_err(|err| BackendError::Provider {
                reason: format!("{err:?}"),
            })?;

        let mut decoder = SseDecoder::default();
        let mut acc = ResponsesAccumulator::default();
        for payload in decoder.push(&client_sink.bytes) {
            if let Ok(event) = serde_json::from_str::<Value>(&payload) {
                acc.ingest(&event);
            }
        }
        for payload in decoder.finish() {
            if let Ok(event) = serde_json::from_str::<Value>(&payload) {
                acc.ingest(&event);
            }
        }
        Ok(acc.text)
    }

    const fn default_client_id(provider: ProviderId) -> &'static str {
        match provider {
            ProviderId::OpenAi => DEFAULT_OPENAI_CLIENT_ID,
            ProviderId::Anthropic => DEFAULT_CLAUDE_CLIENT_ID,
        }
    }

    #[must_use]
    pub fn record_usage_entry(input: &RecordUsageInput<'_>) -> UsageLogEntry {
        let RecordUsageInput {
            model,
            source,
            scope_folder,
            compiled_system_prompt,
            agents_chain,
            actual,
        } = *input;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let (input_tokens, output_tokens, cached_tokens, estimated) = if let Some(reported) = actual
        {
            (reported.input, reported.output, reported.cached, false)
        } else {
            let input = (compiled_system_prompt.len() as u64 / 4).max(32);
            (input, 185, (input * 3) / 4, true)
        };
        UsageLogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp_ms: now_ms,
            model: model.to_string(),
            source: source.to_string(),
            scope_folder: scope_folder.to_string(),
            input_tokens,
            output_tokens,
            cached_tokens,
            estimated,
            injected_agents_files: agents_chain
                .iter()
                .map(|(path, _, _)| path.clone())
                .collect(),
            compiled_system_prompt: compiled_system_prompt.to_string(),
        }
    }

    #[must_use]
    pub fn summarize_usage(logs: &[UsageLogEntry]) -> BTreeMap<String, u64> {
        let mut totals = BTreeMap::new();
        let total_requests = logs.len() as u64;
        let input_tokens: u64 = logs.iter().map(|l| l.input_tokens).sum();
        let output_tokens: u64 = logs.iter().map(|l| l.output_tokens).sum();
        let cached_tokens: u64 = logs.iter().map(|l| l.cached_tokens).sum();
        totals.insert("requests".to_string(), total_requests);
        totals.insert("inputTokens".to_string(), input_tokens);
        totals.insert("outputTokens".to_string(), output_tokens);
        totals.insert("cachedTokens".to_string(), cached_tokens);
        totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(input: u64, output: u64, cached: u64) -> UsageLogEntry {
        UsageLogEntry {
            id: String::new(),
            timestamp_ms: 0,
            model: "m".to_string(),
            source: "s".to_string(),
            scope_folder: ".".to_string(),
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
            estimated: true,
            injected_agents_files: Vec::new(),
            compiled_system_prompt: String::new(),
        }
    }

    #[test]
    fn chat_completions_become_responses_wire() {
        let out = ProviderHelpers::normalize_to_responses_wire(
            ProviderId::OpenAi,
            &json!({
                "model": "gpt-5",
                "messages": [
                    { "role": "system", "content": "Be brief." },
                    { "role": "user", "content": "hi" }
                ]
            }),
        )
        .unwrap();
        assert_eq!(
            (
                &out["model"],
                &out["instructions"],
                &out["stream"],
                &out["store"]
            ),
            (
                &json!("gpt-5"),
                &json!("Be brief."),
                &json!(true),
                &json!(false)
            )
        );
        let input = out["input"].as_array().unwrap();
        assert_eq!(input.len(), 1);
        assert_eq!(
            (&input[0]["type"], &input[0]["role"]),
            (&json!("message"), &json!("user"))
        );
    }

    #[test]
    fn anthropic_messages_become_responses_wire() {
        let out = ProviderHelpers::normalize_to_responses_wire(
            ProviderId::Anthropic,
            &json!({
                "model": "claude-x",
                "max_tokens": 64,
                "system": [{ "type": "text", "text": "Be brief." }],
                "messages": [{ "role": "user", "content": "hi" }]
            }),
        )
        .unwrap();
        assert_eq!(
            (
                &out["model"],
                &out["instructions"],
                &out["max_output_tokens"]
            ),
            (&json!("claude-x"), &json!("Be brief."), &json!(64))
        );
        assert_eq!(out["input"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn invalid_payloads_are_bad_requests() {
        for (provider, body) in [
            (ProviderId::OpenAi, json!({ "messages": [] })),
            (ProviderId::OpenAi, json!({ "model": "m" })),
            (
                ProviderId::Anthropic,
                json!({ "model": "m", "max_tokens": 1, "top_k": 3, "messages": [] }),
            ),
            (
                ProviderId::Anthropic,
                json!({ "model": "m", "max_tokens": 1, "system": 5, "messages": [] }),
            ),
        ] {
            let err = ProviderHelpers::normalize_to_responses_wire(provider, &body).unwrap_err();
            assert!(
                matches!(err, BackendError::BadRequest { .. }),
                "{body}: {err}"
            );
        }
    }

    #[test]
    fn usage_totals_sum_every_entry() {
        let empty = ProviderHelpers::summarize_usage(&[]);
        assert_eq!(
            empty.into_iter().collect::<Vec<_>>(),
            [
                ("cachedTokens".to_string(), 0),
                ("inputTokens".to_string(), 0),
                ("outputTokens".to_string(), 0),
                ("requests".to_string(), 0)
            ]
        );
        let totals = ProviderHelpers::summarize_usage(&[entry(10, 2, 5), entry(30, 4, 0)]);
        assert_eq!(totals["requests"], 2);
        assert_eq!(totals["inputTokens"], 40);
        assert_eq!(totals["outputTokens"], 6);
        assert_eq!(totals["cachedTokens"], 5);
    }

    #[test]
    fn usage_entries_estimate_tokens_from_the_prompt() {
        let chain = vec![
            ("AGENTS.md".to_string(), "x".to_string(), "sha".to_string()),
            (
                "a/AGENTS.md".to_string(),
                "y".to_string(),
                "sha".to_string(),
            ),
        ];
        let input = |prompt: &'static str| RecordUsageInput {
            model: "m",
            source: "model",
            scope_folder: "a",
            compiled_system_prompt: prompt,
            agents_chain: &chain,
            actual: None,
        };
        let short = ProviderHelpers::record_usage_entry(&input("tiny"));
        assert_eq!((short.input_tokens, short.cached_tokens), (32, 24));
        assert_eq!(short.injected_agents_files, ["AGENTS.md", "a/AGENTS.md"]);
        assert_eq!(
            (short.model.as_str(), short.scope_folder.as_str()),
            ("m", "a")
        );
        let long_prompt = "x".repeat(400);
        let long = ProviderHelpers::record_usage_entry(&RecordUsageInput {
            compiled_system_prompt: &long_prompt,
            ..input("")
        });
        assert_eq!(
            (long.input_tokens, long.cached_tokens, long.output_tokens),
            (100, 75, 185)
        );
        assert_ne!(short.id, long.id);
        assert!(short.estimated);
        let real = ProviderHelpers::record_usage_entry(&RecordUsageInput {
            actual: Some(ReportedUsage {
                input: 900,
                output: 42,
                cached: 300,
            }),
            ..input("tiny")
        });
        assert_eq!(
            (real.input_tokens, real.output_tokens, real.cached_tokens),
            (900, 42, 300)
        );
        assert!(!real.estimated);
    }

    #[test]
    fn catalog_ids_are_unique_and_prefixed_by_provider() {
        let models = ProviderHelpers::catalog_models();
        let mut ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), models.len());
        assert!(
            models
                .iter()
                .all(|m| m.id.starts_with(&format!("{}/", m.provider)))
        );
    }
}
