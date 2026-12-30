//! Every model a provider offers (`GET <base>/models`), cached for a day in
//! `model-catalog.json` of the repo's session data folder so pickers do not call the provider each time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::retry::{RetryHelpers, RetryPolicy};
use super::{HttpHelpers, LlmError, ModelClient, Provider};
use crate::scope::AtomicFile;

/// How long a fetched list is used before it is fetched again.
pub const CATALOG_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// One model of a provider's list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    /// The provider's display name, when it gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Context window in tokens, when the provider gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
}

/// A saved list.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub fetched_ms: u64,
    pub models: Vec<CatalogModel>,
    /// Effort levels of an agent CLI's session, when it has an effort selector.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

pub struct ModelCatalog;

impl ModelCatalog {
    /// The provider's model list, read with `client`'s key and base URL. `None` for a
    /// client that has no list (a CLI instance, a scripted or replayed client).
    pub async fn fetch(client: &ModelClient) -> Option<Result<Vec<CatalogModel>, LlmError>> {
        let (request, url, provider) = match client {
            ModelClient::Anthropic(c) => c.models_request(),
            ModelClient::OpenAi(c) => c.models_request(),
            _ => return None,
        };
        Some(Self::get(request, &url, provider).await)
    }

    async fn get(
        request: reqwest::RequestBuilder,
        url: &str,
        provider: Provider,
    ) -> Result<Vec<CatalogModel>, LlmError> {
        let text = RetryHelpers::send(request, url, &RetryPolicy::STANDARD).await?;
        let value = HttpHelpers::decode(url, &text)?;
        Ok(Self::parse(&value, provider))
    }

    /// The `data` list of a models reply, sorted by id. OpenAI's own list also names
    /// embedding, audio and image models; only the chat ones are kept.
    pub fn parse(value: &Value, provider: Provider) -> Vec<CatalogModel> {
        let mut models: Vec<CatalogModel> = value
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.to_string();
                let name = ["display_name", "name"]
                    .iter()
                    .find_map(|k| m.get(*k).and_then(Value::as_str))
                    .filter(|n| *n != id)
                    .map(str::to_string);
                let context = ["context_length", "context_window", "max_input_tokens"]
                    .iter()
                    .find_map(|k| m.get(*k).and_then(Value::as_u64));
                Some(CatalogModel { id, name, context })
            })
            .filter(|m| provider != Provider::OpenAi || Self::is_chat(&m.id))
            .collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        models.dedup_by(|a, b| a.id == b.id);
        models
    }

    fn is_chat(id: &str) -> bool {
        const NOT_CHAT: [&str; 11] = [
            "embedding",
            "whisper",
            "tts",
            "dall-e",
            "moderation",
            "davinci",
            "babbage",
            "audio",
            "realtime",
            "transcribe",
            "image",
        ];
        !NOT_CHAT.iter().any(|word| id.contains(word))
    }
}

/// The saved lists, one per provider label (`openrouter`, `openrouter:work`).
pub struct CatalogCache {
    path: PathBuf,
}

impl CatalogCache {
    pub fn new(root: &Path) -> Self {
        Self {
            path: crate::scope::UserState::dir(root).join("model-catalog.json"),
        }
    }

    /// An empty folder of Connor's own, made when it is missing: a CLI adapter that is asked
    /// for its models runs there, so no hook or setting of the repo takes part.
    pub fn probe_dir(&self) -> std::io::Result<PathBuf> {
        let dir = self.path.with_file_name("model-probe");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or_default(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    /// Every saved list; an unreadable file counts as empty.
    pub fn read(&self) -> BTreeMap<String, CatalogEntry> {
        std::fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Saves `entry` for `label`, keeping the others.
    pub fn save(&self, label: &str, entry: CatalogEntry) -> std::io::Result<()> {
        let mut all = self.read();
        all.insert(label.to_string(), entry);
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string(&all).map_err(std::io::Error::other)?;
        AtomicFile::write(&self.path, text.as_bytes())
    }

    /// `true` while `entry` is younger than [`CATALOG_TTL_MS`] at `now_ms`.
    pub fn fresh(entry: &CatalogEntry, now_ms: u64) -> bool {
        now_ms.saturating_sub(entry.fetched_ms) < CATALOG_TTL_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_names_and_context_and_keeps_only_openai_chat_models() {
        let openrouter = json!({ "data": [
            { "id": "z/b", "name": "Z B", "context_length": 128_000 },
            { "id": "a/a", "name": "a/a" },
            { "id": "c/c", "name": "C C", "max_input_tokens": 200_000 },
        ]});
        assert_eq!(
            ModelCatalog::parse(&openrouter, Provider::OpenRouter),
            vec![
                CatalogModel {
                    id: "a/a".into(),
                    name: None,
                    context: None
                },
                CatalogModel {
                    id: "c/c".into(),
                    name: Some("C C".into()),
                    context: Some(200_000)
                },
                CatalogModel {
                    id: "z/b".into(),
                    name: Some("Z B".into()),
                    context: Some(128_000)
                },
            ]
        );
        let openai = json!({ "data": [{ "id": "gpt-5" }, { "id": "text-embedding-3-small" }, { "id": "whisper-1" }] });
        let ids: Vec<String> = ModelCatalog::parse(&openai, Provider::OpenAi)
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["gpt-5"]);
        let anthropic = json!({ "data": [{ "id": "claude-x", "display_name": "Claude X" }] });
        assert_eq!(
            ModelCatalog::parse(&anthropic, Provider::Anthropic)[0]
                .name
                .as_deref(),
            Some("Claude X")
        );
    }

    #[test]
    fn the_cache_keeps_each_provider_and_ages_out_after_a_day() {
        let root = crate::scope::TestRepo::new("catalog-cache");
        let cache = CatalogCache::new(&root);
        let entry = |ms| CatalogEntry {
            fetched_ms: ms,
            models: vec![CatalogModel {
                id: "m".into(),
                name: None,
                context: None,
            }],
            efforts: Vec::new(),
        };
        cache.save("openai", entry(1)).unwrap();
        cache.save("openrouter", entry(2)).unwrap();
        let all = cache.read();
        assert_eq!(all.len(), 2);
        assert!(CatalogCache::fresh(
            &all["openrouter"],
            2 + CATALOG_TTL_MS - 1
        ));
        assert!(!CatalogCache::fresh(&all["openrouter"], 2 + CATALOG_TTL_MS));
    }
}
